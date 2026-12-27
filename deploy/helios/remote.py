"""Apply a verified native release on Helios, with a recoverable activation journal."""

import base64
from contextlib import closing, contextmanager
import importlib.util
import json
import msvcrt
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import time
from urllib.request import ProxyHandler, Request, build_opener
from uuid import uuid4

from artifact import BINARIES, MANAGERS, RUN_ID, catalog, digest, package, unpack, verify_tree, write_json

ROOT = Path(r'C:\Users\USER\Desktop\APIBond')
APP = ROOT / 'app'
LIVE = APP / 'work/live'
WEB = APP / 'dashboard/apps/dashboard'
RUNS = ROOT / 'deployments'
ACTIVE = RUNS / 'active.json'
PYTHON = APP / 'runtime/python/python.exe'
NODE = APP / 'runtime/node/node.exe'
TASKS = ('APIBond-Helios-Runtime', 'APIBond-Helios-Bridge', 'APIBond-Helios-Dashboard')
GATEWAY_RULE = 'APIBond Helios gateway from LAN'
HTTP = build_opener(ProxyHandler({}))


def read(path):
    return json.loads(Path(path).read_bytes())


def powershell(script, timeout=45):
    prefix = "$ErrorActionPreference='Stop';$ProgressPreference='SilentlyContinue';[Console]::OutputEncoding=[Text.Encoding]::UTF8;\n"
    encoded = base64.b64encode((prefix + script).encode('utf-16-le')).decode('ascii')
    result = subprocess.run(['powershell.exe', '-NoProfile', '-NonInteractive', '-EncodedCommand', encoded],
                            capture_output=True, timeout=timeout)
    if result.returncode:
        raise RuntimeError('Windows operation failed: ' + result.stderr.decode('utf-8', 'replace')[-500:])
    return result.stdout.decode('utf-8', 'replace').strip()


@contextmanager
def lock():
    RUNS.mkdir(exist_ok=True)
    with (RUNS / 'deploy.lock').open('a+b') as file:
        if file.tell() == 0:
            file.write(b'\0'); file.flush()
        file.seek(0)
        msvcrt.locking(file.fileno(), msvcrt.LK_NBLCK, 1)
        try:
            yield
        finally:
            file.seek(0)
            msvcrt.locking(file.fileno(), msvcrt.LK_UNLCK, 1)


def manager():
    spec = importlib.util.spec_from_file_location('native_manager', APP / 'deploy/apibond-live.py')
    native = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(native)
    return native


def runtime():
    native = manager()
    with native.locked(LIVE / '.runtime.lock'):
        return native.Runtime(LIVE)


def wait_for(test, seconds, message):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        try:
            if test():
                return
        except (OSError, ValueError, RuntimeError, KeyError):
            pass
        time.sleep(1)
    raise RuntimeError(message)


def json_request(url, headers=None):
    with HTTP.open(Request(url, headers=headers or {}), timeout=4) as response:
        return json.load(response)


def verify_running(releases=None):
    rt = runtime()
    if not rt.ready() or (releases is not None and rt.state['releases'] != releases):
        return False
    if json_request('http://127.0.0.1:18182/health').get('status') != 'ok':
        return False
    env_file = WEB / 'docker/.env'
    token = next(line.split('=', 1)[1] for line in env_file.read_text(encoding='utf-8-sig').splitlines()
                 if line.startswith('APIBOND_BRIDGE_TOKEN='))
    if json_request('http://127.0.0.1:18183/ping', {'Authorization': 'Bearer ' + token}).get('service') != 'apibond-dashboard-bridge':
        return False
    return bool(json_request('http://127.0.0.1:18180/v1/models').get('data'))


def binary_paths(releases):
    return {name: LIVE / 'releases' / releases[component] / name
            for component, name in zip(('gateway', 'worker', 'server'), BINARIES)}


def live_code():
    return [('manager/' + name, APP / 'deploy' / name) for name in MANAGERS] + [
        ('host', APP / 'dashboard/host'), ('web', WEB / 'dist')]


def preflight(candidate, manifest):
    verify_tree(candidate, manifest)
    if manifest['kind'] == 'source':
        for name, exe, flag in (('node', NODE, '-v'), ('python', PYTHON, '--version')):
            installed = subprocess.check_output([exe, flag], text=True, timeout=15).strip()
            if installed != manifest['toolchain'][name]:
                raise RuntimeError(f'Helios {name} version differs from build environment')
    rt = runtime()
    if not verify_running():
        raise RuntimeError('Current installation is not healthy')
    for binary in BINARIES[:2]:
        subprocess.run([candidate / 'binaries' / binary, '--config', rt.config, '--check'],
                       env=rt.env(), cwd=APP, check=True, timeout=30)
    if manifest['kind'] == 'rehearsal':
        for name, source in binary_paths(rt.state['releases']).items():
            if digest(source) != digest(candidate / 'binaries' / name):
                raise RuntimeError('Rehearsal binary changed')
        for relative, live in live_code():
            staged = candidate / relative
            if live.is_file():
                if digest(staged) != digest(live):
                    raise RuntimeError('Rehearsal manager changed')
            else:
                for name, record in catalog(staged).items():
                    if digest(live / name) != record['sha256']:
                        raise RuntimeError('Rehearsal installed code changed')


def task_command(name, action):
    if name not in TASKS:
        raise ValueError('Unexpected production task')
    powershell(f"{action}-ScheduledTask -TaskName '{name}' | Out-Null")


def stop_web(name, port, exe, argument):
    powershell(f"""
Disable-ScheduledTask -TaskName '{name}' | Out-Null
$listeners=@(Get-NetTCPConnection -State Listen -LocalPort {port} -ErrorAction SilentlyContinue | Select-Object -ExpandProperty OwningProcess -Unique)
foreach($id in $listeners) {{
    $proc=Get-CimInstance Win32_Process -Filter ('ProcessId='+$id)
    if($proc.ExecutablePath -ne '{exe}' -or $proc.CommandLine -notlike '*{argument}*') {{ throw 'Unexpected application listener' }}
    Stop-Process -Id $id -Force
}}
for($i=0;$i -lt 20;$i++) {{
    if(!(Get-NetTCPConnection -State Listen -LocalPort {port} -ErrorAction SilentlyContinue)) {{break}}
    Start-Sleep -Seconds 1
}}
if(Get-NetTCPConnection -State Listen -LocalPort {port} -ErrorAction SilentlyContinue) {{throw 'Application listener did not stop'}}
if((Get-ScheduledTask -TaskName '{name}').State -eq 'Running') {{Stop-ScheduledTask -TaskName '{name}'}}
""", timeout=50)


def stop_services(recovery=False):
    task_command(TASKS[0], 'Disable')
    stop_web(TASKS[2], 18182, NODE, 'dist/server/index.js')
    stop_web(TASKS[1], 18183, PYTHON, 'dashboard\\host\\bridge.py')
    arguments = [PYTHON, APP / 'deploy/apibond-live.py', 'stop']
    if recovery:
        arguments.append('--skip-drain')
    subprocess.run(arguments, cwd=APP, check=True, timeout=300)
    if runtime().state['processes']:
        raise RuntimeError('Managed runtime did not stop')
    powershell(f"if((Get-ScheduledTask -TaskName '{TASKS[0]}').State -eq 'Running'){{Stop-ScheduledTask -TaskName '{TASKS[0]}'}}")


def select_releases(releases):
    native = manager()
    with native.locked(LIVE / '.runtime.lock'):
        rt = native.Runtime(LIVE)
        if rt.state['processes']:
            raise RuntimeError('Cannot change selected releases while running')
        rt.state['releases'] = releases
        rt.save()


def gate(run_id, enabled):
    name = 'APIBond-Deploy-Ingress-' + run_id
    if enabled:
        powershell(f"if(!(Get-NetFirewallRule -DisplayName '{name}' -ErrorAction SilentlyContinue)){{New-NetFirewallRule -DisplayName '{name}' -Direction Inbound -Action Block -Protocol TCP -LocalAddress 192.168.0.31 -LocalPort 18180,18181,18182 | Out-Null}}")
    else:
        powershell(f"$rule=Get-NetFirewallRule -DisplayName '{name}' -ErrorAction SilentlyContinue; if($rule){{$rule | Remove-NetFirewallRule}}")


def firewall_program(release):
    path = LIVE / 'releases' / release / 'apibond-gateway.exe'
    if not path.is_file():
        raise RuntimeError('Gateway executable for firewall rule missing')
    powershell(f"$rules=@(Get-NetFirewallRule -DisplayName '{GATEWAY_RULE}'); if($rules.Count -ne 1 -or [string]$rules[0].Direction -ne 'Inbound' -or [string]$rules[0].Action -ne 'Allow'){{throw 'Unexpected gateway firewall rule'}}; $rules | Get-NetFirewallApplicationFilter | Set-NetFirewallApplicationFilter -Program '{path}' | Out-Null")


def start_services(releases):
    firewall_program(releases['gateway'])
    for task in TASKS:
        task_command(task, 'Enable')
        powershell(f"if((Get-ScheduledTask -TaskName '{task}').State -ne 'Running'){{Start-ScheduledTask -TaskName '{task}'}}")
        if task == TASKS[0]:
            wait_for(lambda: runtime().ready(), 150, 'Native gateway and worker did not become ready')
    wait_for(lambda: verify_running(releases), 60, 'Native runtime, bridge, or dashboard health failed')


def backup_data(run):
    backup = run / 'backup'
    backup.mkdir(exist_ok=False)
    for name in ('apibond.json', 'ruvent-server.json', 'managed-runtime.json', 'token', 'admin-token.dpapi', 'backend-env.dpapi'):
        source = LIVE / name
        if source.is_file():
            shutil.copy2(source, backup / name)
    shutil.copytree(LIVE / '.apibond', backup / '.apibond')
    journal = read(LIVE / 'ruvent-server.json').get('journal')
    if journal:
        # Ruvent 0.2 only. 0.3 never reads it, but a rollback to 0.2 does.
        shutil.copytree(Path(journal), backup / 'journal')
        if catalog(Path(journal)) != catalog(backup / 'journal'):
            raise RuntimeError('Ruvent journal backup mismatch')
    for source, name in ((WEB / 'data/login.sqlite', 'login.sqlite'),
                         (APP / 'dashboard/work/telemetry.sqlite3', 'telemetry.sqlite3')):
        if source.is_file():
            with closing(sqlite3.connect(source.resolve().as_uri() + '?mode=ro', uri=True)) as db, closing(sqlite3.connect(backup / name)) as copy:
                db.backup(copy)
                if copy.execute('PRAGMA quick_check').fetchone() != ('ok',):
                    raise RuntimeError('SQLite backup integrity check failed')
    if (WEB / 'data/session.key').is_file():
        shutil.copy2(WEB / 'data/session.key', backup / 'session.key')
    write_json(backup / 'manifest.json', catalog(backup))


# Ruvent 0.3 is memory only and rejects a file that still has any of these.
RUVENT_REMOVED = ('journal', 'durability', 'storage', 'server_id')


def migrate_event_config(path):
    config = read(path)
    for key in RUVENT_REMOVED:
        config.pop(key, None)
    for section, key in (('engine', 'ack_every'), ('memory', 'release'), ('connection', 'spool_piece')):
        config.get(section, {}).pop(key, None)
    if config != read(path):
        write_json(path, config)


def restore_event_config(run):
    saved = run / 'backup/ruvent-server.json'
    if saved.is_file():
        shutil.copy2(saved, LIVE / 'ruvent-server.json')


def transition(run, active, phase):
    active['phase'] = phase
    write_json(ACTIVE, active)
    write_json(run / 'status.json', {'status': 'running', **active})
    print(phase, flush=True)


def replace_code(run):
    previous = run / 'previous'
    for relative, live in live_code():
        source = run / 'candidate' / relative
        old = previous / relative
        old.parent.mkdir(parents=True, exist_ok=True)
        if old.exists() or not live.exists() or not source.exists():
            raise RuntimeError(f'Unexpected application swap paths: {relative}')
        live.rename(old)
        source.rename(live)


def restore_code(run):
    previous = run / 'previous'
    for relative, live in reversed(live_code()):
        old = previous / relative
        if old.exists():
            if live.exists():
                failed = run / 'discarded' / uuid4().hex / relative
                failed.parent.mkdir(parents=True)
                live.rename(failed)
            old.rename(live)
        elif not live.exists():
            raise RuntimeError('Prior application missing during rollback')


def finish(run, active, manifest):
    selected = {component: active['runId'] for component in ('server', 'worker', 'gateway')}
    start_services(selected)
    write_json(APP / 'release.json', {key: manifest[key] for key in ('kind', 'revision', 'version', 'runId')})
    gate(active['runId'], False)
    write_json(run / 'status.json', {'status': 'success', 'runId': active['runId'], 'revision': manifest['revision'],
                                    'release': selected, 'attempts': active['attempts']})
    ACTIVE.unlink()


def wait_for_idle(run, rt):
    # The manager checks again after ingress closes for requests racing the gate.
    write_json(run / 'status.json', {'status': 'running', 'runId': run.name, 'phase': 'waiting-for-idle'})

    def idle():
        rows = rt.gateway_probe('/status')['backends']
        return all(not row['active'] and not row['queued'] for row in rows)

    wait_for(idle, 1800, 'No idle interval; existing services left running')


def apply(run):
    with lock():
        manifest = read(run / 'release.json')
        if ACTIVE.exists():
            active = read(ACTIVE)
            if active['runId'] != run.name:
                raise RuntimeError('Another deployment is incomplete')
            if active['phase'] in ('activating', 'needs-recovery'):
                active['attempts'] += 1
                transition(run, active, 'activating')
                try:
                    try:
                        healthy = verify_running({name: run.name for name in ('server', 'worker', 'gateway')})
                    except (OSError, RuntimeError, ValueError, KeyError):
                        healthy = False
                    if not healthy:
                        stop_services(recovery=True)
                    finish(run, active, manifest)
                except Exception:
                    transition(run, active, 'needs-recovery')
                    write_json(run / 'status.json', {'status': 'needs-recovery', **active})
                    raise
                return
            active['attempts'] += 1
            rollback(run, active)
            return
        candidate = run / 'candidate'
        preflight(candidate, manifest)
        rt = runtime()
        wait_for_idle(run, rt)
        current = rt.state['releases']
        active = {'runId': run.name, 'previousReleases': current, 'phase': 'stopping', 'attempts': 1}
        transition(run, active, 'stopping')
        try:
            gate(run.name, True)
            stop_services()
            transition(run, active, 'backup')
            backup_data(run)
            transition(run, active, 'swapping')
            replace_code(run)
            if manifest['kind'] != 'rehearsal':
                migrate_event_config(LIVE / 'ruvent-server.json')
            destination = LIVE / 'releases' / run.name
            if destination.exists():
                raise RuntimeError('Native release already exists')
            (candidate / 'binaries').rename(destination)
            select_releases({name: run.name for name in ('server', 'worker', 'gateway')})
            transition(run, active, 'activating')
            finish(run, active, manifest)
        except Exception:
            if active['phase'] == 'activating':
                transition(run, active, 'needs-recovery')
                write_json(run / 'status.json', {'status': 'needs-recovery', **active})
            else:
                rollback(run, active)
            raise


def rollback(run, active):
    transition(run, active, 'rolling-back')
    try:
        # A failed drain leaves the original runtime intact. Stopping it
        # again would repeat the timeout and leave ingress closed.
        rt = runtime()
        intact = (not (run / 'backup').exists() and not (run / 'previous').exists()
                  and rt.state['releases'] == active['previousReleases'] and rt.ready())
        if not intact:
            if rt.state['processes']:
                stop_services()
            restore_code(run)
            restore_event_config(run)
            select_releases(active['previousReleases'])
        start_services(active['previousReleases'])
        gate(run.name, False)
        write_json(run / 'status.json', {'status': 'rolled-back', 'runId': run.name})
        ACTIVE.unlink()
    except Exception:
        write_json(run / 'status.json', {'status': 'needs-recovery', **active})
        raise


def prepare(run, sha):
    with lock():
        if ACTIVE.exists():
            raise RuntimeError('Previous deployment journal remains')
        manifest = unpack(run / 'release.zip', run / 'candidate', sha, run.name)
        preflight(run / 'candidate', manifest)
        write_json(run / 'release.json', manifest)
        powershell(f"""
$principal=New-ScheduledTaskPrincipal -UserId SYSTEM -LogonType ServiceAccount -RunLevel Highest
$settings=New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -MultipleInstances IgnoreNew -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
$name='APIBond-Deploy-{run.name}'
if(Get-ScheduledTask -TaskName $name -ErrorAction SilentlyContinue){{throw 'Deployment task already exists'}}
$action=New-ScheduledTaskAction -Execute '{PYTHON}' -Argument '-u "{run / 'remote.py'}" apply {run.name}' -WorkingDirectory '{run}'
Register-ScheduledTask -TaskName $name -Action $action -Principal $principal -Settings $settings | Out-Null
$recovery='{ROOT / 'ops/Recover-Deployment.ps1'}'
$previous=Get-ScheduledTask -TaskName 'APIBond-Deployment-Recovery' -ErrorAction SilentlyContinue
if($previous -and $previous.Actions.Arguments -notlike ('*'+$recovery+'*')){{throw 'Recovery task has another owner'}}
Copy-Item -LiteralPath '{run / 'Recover-Deployment.ps1'}' -Destination $recovery -Force
$recoveryAction=New-ScheduledTaskAction -Execute 'powershell.exe' -Argument ('-NoProfile -NonInteractive -ExecutionPolicy Bypass -WindowStyle Hidden -File "'+$recovery+'"')
$boot=New-ScheduledTaskTrigger -AtStartup
$periodic=New-ScheduledTaskTrigger -Once -At (Get-Date).AddMinutes(5) -RepetitionInterval (New-TimeSpan -Minutes 5)
Register-ScheduledTask -TaskName 'APIBond-Deployment-Recovery' -Action $recoveryAction -Trigger @($boot,$periodic) -Principal $principal -Settings $settings -Force | Out-Null
""")
        write_json(run / 'status.json', {'status': 'prepared', 'runId': run.name, 'revision': manifest['revision']})


def export_installed(run):
    with lock():
        if ACTIVE.exists() or not verify_running():
            raise RuntimeError('Current installation is not ready for a rehearsal')
        rt = runtime()
        metadata = read(APP / 'release.json') if (APP / 'release.json').is_file() else {}
        package(run / 'export', run / 'release.zip', {'runId': run.name, 'kind': 'rehearsal',
                'revision': metadata.get('revision'), 'version': metadata.get('version', 'installed')},
                binary_paths(rt.state['releases']), APP / 'deploy', APP / 'dashboard/host', WEB / 'dist')
        print(digest(run / 'release.zip'))


def main():
    if os.environ.get('COMPUTERNAME', '').upper() != 'DESKTOP-4U4V5A8' or ROOT.resolve(strict=True) != ROOT:
        raise RuntimeError('Wrong deployment host or root')
    action, run_id = sys.argv[1:3]
    if not RUN_ID.fullmatch(run_id):
        raise ValueError('Invalid run ID')
    run = RUNS / run_id
    if run.resolve(strict=True).parent != RUNS:
        raise RuntimeError('Unexpected deployment directory')
    if action == 'prepare':
        prepare(run, sys.argv[3])
    elif action == 'apply':
        apply(run)
    elif action == 'export':
        export_installed(run)
    else:
        raise ValueError('Unknown deployment action')


if __name__ == '__main__':
    try:
        main()
    except Exception as error:
        if len(sys.argv) >= 3 and RUN_ID.fullmatch(sys.argv[2]):
            run = RUNS / sys.argv[2]
            if run.is_dir():
                with (run / 'errors.log').open('a', encoding='utf-8') as log:
                    log.write(f'{type(error).__name__}: {error}\n')
                if not (run / 'status.json').exists() or read(run / 'status.json').get('status') in ('prepared', 'running'):
                    write_json(run / 'status.json', {'status':'failed', 'runId':run.name, 'error':type(error).__name__})
        raise
