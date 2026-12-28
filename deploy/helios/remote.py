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
import tempfile
import time
import winreg
from urllib.request import ProxyHandler, Request, build_opener
from uuid import uuid4
from zipfile import ZipFile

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
INGRESS = {'listen': '192.168.0.31:18181', 'proxy_ip': '192.168.0.6'}
PORTPROXY_TARGET = '127.0.0.1/18180'
PART_MEMORY_BYTES = 256 * 1024 * 1024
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


def deployment_mode(manifest, releases):
    if manifest['kind'] != 'source':
        return 'full'
    files = manifest['files']
    for name, path in binary_paths(releases).items():
        if digest(path) != files['binaries/' + name]['sha256']:
            return 'full'
    for relative, live in live_code():
        if relative.startswith('manager/'):
            if digest(live) != files[relative]['sha256']:
                return 'full'
            continue
        expected = {key.removeprefix(relative + '/'): value for key, value in files.items()
                    if key.startswith(relative + '/')}
        installed = catalog(live)
        if relative == 'host':
            installed = {k: v for k, v in installed.items() if '__pycache__' not in Path(k).parts}
        if installed != expected:
            if relative == 'web' and server_files(installed) == server_files(expected):
                return 'front'
            return 'full'
    return 'unchanged'


def server_files(files):
    return {name: record for name, record in files.items() if not name.startswith('front/')}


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
    with tempfile.TemporaryDirectory(dir=candidate.parent) as directory:
        config_path = rt.config
        if manifest['kind'] == 'source':
            config_path = Path(directory) / 'apibond.json'
            write_json(config_path, ingress_config(read(rt.config), portproxy_target()))
        for binary in BINARIES[:2]:
            subprocess.run([candidate / 'binaries' / binary, '--config', config_path, '--check'],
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


def portproxy_target():
    try:
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r'SYSTEM\CurrentControlSet\Services\PortProxy\v4tov4\tcp') as key:
            return winreg.QueryValueEx(key, '192.168.0.31/18181')[0]
    except FileNotFoundError:
        return None


def set_portproxy(enabled):
    target = portproxy_target()
    expected = PORTPROXY_TARGET if enabled else None
    if target == expected:
        return
    if target not in (None, PORTPROXY_TARGET):
        raise RuntimeError('Unexpected owner of the Helios ingress forwarding rule')
    command = ['netsh.exe', 'interface', 'portproxy', 'add' if enabled else 'delete',
               'v4tov4', 'listenaddress=192.168.0.31', 'listenport=18181']
    if enabled:
        command.extend(['connectaddress=127.0.0.1', 'connectport=18180'])
    subprocess.run(command, check=True, timeout=20, capture_output=True)
    wait_for(lambda: portproxy_target() == expected, 10, 'Port forwarding change not confirmed')
    if not enabled:
        powershell("for($i=0;$i -lt 50;$i++){if(!(Get-NetTCPConnection -State Listen -LocalPort 18181 -ErrorAction SilentlyContinue)){return};Start-Sleep -Milliseconds 200};throw 'Ingress still bound'")


def ingress_config(doc, target):
    previous = doc.setdefault('runtime', {}).get('signed_ingress')
    if previous not in (None, INGRESS) or target not in (None, PORTPROXY_TARGET):
        raise RuntimeError('Unexpected proxy listener or forwarding target')
    if not (LIVE / '.apibond/ingress.key').is_file():
        raise RuntimeError('Signed ingress requires an existing LAN verification key')
    doc['runtime']['signed_ingress'] = INGRESS
    doc['events'].setdefault('part_memory_bytes', PART_MEMORY_BYTES)
    return doc


def migrate_ingress(run):
    # The native listener keeps the existing firewall scope and NPM destination.
    path = LIVE / 'apibond.json'
    target = portproxy_target()
    doc = ingress_config(read(path), target)
    if not (run / 'backup/apibond.json').is_file() or digest(path) != digest(run / 'backup/apibond.json'):
        raise RuntimeError('Live config changed since backup')
    write_json(run / 'prior-ingress.json', {'forwarded': target == PORTPROXY_TARGET})
    if doc != read(path):
        write_json(path, doc)
    set_portproxy(False)


def restore_ingress(run):
    marker = run / 'prior-ingress.json'
    if marker.is_file():
        saved = run / 'backup/apibond.json'
        if digest(saved) != read(run / 'backup/manifest.json')['apibond.json']['sha256']:
            raise RuntimeError('Invalid ingress recovery copy')
        destination = LIVE / 'apibond.json'
        temp = destination.with_suffix('.ingress-restore')
        shutil.copyfile(saved, temp)
        temp.replace(destination)
        if read(marker)['forwarded']:
            set_portproxy(True)


def transition(run, active, phase):
    active['phase'] = phase
    write_json(ACTIVE, active)
    write_json(run / 'status.json', {'status': 'running', **active})
    print(phase, flush=True)


def replace_code(run, paths=None):
    previous = run / 'previous'
    for relative, live in live_code() if paths is None else paths:
        source = run / 'candidate' / relative
        old = previous / relative
        old.parent.mkdir(parents=True, exist_ok=True)
        if old.exists() or not live.exists() or not source.exists():
            raise RuntimeError(f'Unexpected application swap paths: {relative}')
        live.rename(old)
        source.rename(live)


def restore_code(run, paths=None):
    previous = run / 'previous'
    for relative, live in reversed(live_code() if paths is None else paths):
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
    if (run / 'prior-ingress.json').is_file():
        pid = int(runtime().state['processes']['gateway']['pid'])
        powershell(f"if(!(Get-NetTCPConnection -LocalAddress 192.168.0.31 -LocalPort 18181 -State Listen -OwningProcess {pid} -ErrorAction SilentlyContinue)){{throw 'Native ingress unavailable'}}")
    record_success(run, manifest, selected, 'full', active['attempts'])
    ACTIVE.unlink()


def record_success(run, manifest, releases, mode, attempts=1):
    write_json(APP / 'release.json', {key: manifest[key] for key in ('kind', 'revision', 'version', 'runId')})
    if mode == 'full':
        gate(run.name, False)
    write_json(run / 'status.json', {'status': 'success', 'runId': run.name, 'revision': manifest['revision'],
                                    'release': releases, 'mode': mode, 'attempts': attempts})


def start_dashboard(releases):
    task_command(TASKS[2], 'Enable')
    powershell(f"if((Get-ScheduledTask -TaskName '{TASKS[2]}').State -ne 'Running'){{Start-ScheduledTask -TaskName '{TASKS[2]}'}}")
    wait_for(lambda: verify_running(releases), 60, 'Dashboard health failed')


def switch_front(run, active, manifest, recovering=False):
    # Node reads the entry filename once at startup. Only that process needs to reload.
    paths = [('web/front', WEB / 'dist/front')]
    releases = active['previousReleases']
    if not recovering:
        transition(run, active, 'front')
        try:
            stop_web(TASKS[2], 18182, NODE, 'dist/server/index.js')
            replace_code(run, paths)
            start_dashboard(releases)
            record_success(run, manifest, releases, 'front')
        except Exception:
            switch_front(run, active, manifest, recovering=True)
            raise
        ACTIVE.unlink()
        return
    transition(run, active, 'front-rollback')
    if (run / 'previous/web/front').exists():
        stop_web(TASKS[2], 18182, NODE, 'dist/server/index.js')
        restore_code(run, paths)
    start_dashboard(releases)
    write_json(APP / 'release.json', active['previousMetadata'])
    write_json(run / 'status.json', {'status': 'rolled-back', 'runId': run.name, 'mode': 'front'})
    ACTIVE.unlink()


def wait_for_idle(run, rt):
    # The manager checks again after ingress closes for requests racing the gate.
    write_json(run / 'status.json', {'status': 'running', 'runId': run.name, 'phase': 'waiting-for-idle'})

    def idle():
        rows = rt.gateway_probe('/status')['backends']
        return (all(not row['active'] and not row['queued'] for row in rows)
                and not rt.gateway_probe('/healthz').get('active_requests', 0))

    wait_for(idle, 1800, 'No idle interval; existing services left running')


def apply(run):
    with lock():
        manifest = read(run / 'release.json')
        if ACTIVE.exists():
            active = read(ACTIVE)
            if active['runId'] != run.name:
                raise RuntimeError('Another deployment is incomplete')
            if active['phase'] in ('front', 'front-rollback'):
                active['attempts'] += 1
                switch_front(run, active, manifest, recovering=True)
                return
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
        status = read(run / 'status.json')
        if status['status'] != 'queued':
            raise RuntimeError('Activation was not requested')
        manifest = validate(run, status, status['sha256'])
        rt = runtime()
        current = rt.state['releases']
        active = {'runId': run.name, 'previousReleases': current, 'phase': 'stopping', 'attempts': 1}
        mode = deployment_mode(manifest, current)
        if mode not in ('front', 'full') or mode != status['mode']:
            raise RuntimeError('Live code changed after activation request')
        if mode == 'front':
            active['previousMetadata'] = status['base']
            switch_front(run, active, manifest)
            return
        wait_for_idle(run, rt)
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
                migrate_ingress(run)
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
            restore_ingress(run)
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
        write_json(run / 'status.json', {'status': 'prepared', 'runId': run.name, 'revision': manifest['revision'],
                                        'base': read(APP / 'release.json'), 'sha256': sha})


def validate(run, status, sha):
    if ACTIVE.exists() or status['runId'] != run.name or status['base'] != read(APP / 'release.json'):
        raise RuntimeError('Installation changed since preparation or recovery pending')
    if sha != status['sha256'] or digest(run / 'release.zip') != sha:
        raise RuntimeError('Staged archive changed')
    with ZipFile(run / 'release.zip') as bundle:
        manifest = json.loads(bundle.read('release.json'))
    if (manifest['runId'] != run.name or manifest['revision'] != status['revision']
            or manifest != read(run / 'release.json') or manifest != read(run / 'candidate/release.json')):
        raise RuntimeError('Staged release metadata changed')
    preflight(run / 'candidate', manifest)
    return manifest


def inspect_candidate(run, sha, activate=False):
    with lock():
        status = read(run / 'status.json')
        if status['status'] != 'prepared':
            raise RuntimeError('Candidate is not prepared')
        manifest = validate(run, status, sha)
        releases = runtime().state['releases']
        mode = deployment_mode(manifest, releases)
        print('Ready', run.name, manifest['revision'], manifest['version'], mode, flush=True)
        if not activate:
            return
        if mode == 'unchanged':
            record_success(run, manifest, releases, mode)
            return
        register_tasks(run)
        write_json(run / 'status.json', {**status, 'status': 'queued', 'mode': mode})


def register_tasks(run):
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
    elif action in ('check', 'activate'):
        inspect_candidate(run, sys.argv[3], activate=action == 'activate')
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
        if len(sys.argv) >= 3 and sys.argv[1] in ('prepare', 'apply') and RUN_ID.fullmatch(sys.argv[2]):
            run = RUNS / sys.argv[2]
            if run.is_dir():
                with (run / 'errors.log').open('a', encoding='utf-8') as log:
                    log.write(f'{type(error).__name__}: {error}\n')
                if ACTIVE.exists() and read(ACTIVE)['runId'] == run.name:
                    write_json(run / 'status.json', {'status': 'needs-recovery', **read(ACTIVE)})
                elif not (run / 'status.json').exists() or read(run / 'status.json').get('status') in ('queued', 'running'):
                    write_json(run / 'status.json', {'status':'failed', 'runId':run.name, 'error':type(error).__name__})
        raise
