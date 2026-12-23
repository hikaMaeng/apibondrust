"""Build one published source revision locally and apply it on Helios."""

import argparse
import base64
import json
import msvcrt
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import time
import tomllib
from datetime import datetime, timezone
from contextlib import contextmanager
from urllib.request import urlopen
from uuid import uuid4

from artifact import BINARIES, RUN_ID, digest, package, write_json


HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
RUNS = REPO / 'work/helios-deploy/runs'
REMOTE = r'C:\Users\USER\Desktop\APIBond'
REMOTE_SCP = 'C:/Users/USER/Desktop/APIBond'
SSH = ['-o', 'BatchMode=yes', '-o', 'StrictHostKeyChecking=yes', '-o', 'ConnectTimeout=10', '-o', 'ServerAliveInterval=15', '-o', 'ServerAliveCountMax=3']
API = 'https://apibond.neurondev.net'
LAN_CURL = ['curl.exe', '-fsS', '--resolve', 'apibond.neurondev.net:443:192.168.0.6']
SMOKE_MODEL = 'qwen38-27b'
TOOLCHAIN = {'rust': 'rustc 1.96.0', 'cargo': 'cargo 1.96.0', 'node': 'v26.4.0',
             'npm': '11.17.0', 'python': 'Python 3.13.15'}
BROWSER_RUNNER = REPO / 'dashboard/scripts/checks/run-headless-browser-test.mjs'


def call(args, cwd=None, env=None, capture=False, log=None):
    print('Running', ' '.join(map(str, args[:5])), flush=True)
    if log is not None:
        with log.open('w', encoding='utf-8') as output, subprocess.Popen(
            [str(arg) for arg in args], cwd=cwd, env=env, stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT, text=True, encoding='utf-8', errors='replace'
        ) as process:
            for line in process.stdout:
                output.write(line)
                output.flush()
                print(line, end='', flush=True)
            code = process.wait()
            if code:
                raise subprocess.CalledProcessError(code, args)
        return
    return subprocess.run([str(arg) for arg in args], cwd=cwd, env=env, check=True,
                          capture_output=capture, text=capture, encoding='utf-8' if capture else None)


def git(*args):
    return call(['git', '-C', REPO, *args], capture=True).stdout.strip()


def repository():
    if Path(git('rev-parse', '--show-toplevel')).resolve() != REPO or git('branch', '--show-current') != 'main':
        raise RuntimeError('Production source must be the main checkout')
    return git('rev-parse', 'HEAD')


def clean():
    if git('status', '--porcelain'):
        raise RuntimeError('Commit intended changes and preserve unrelated work before deployment')


def upstream_head():
    return git('ls-remote', 'origin', 'refs/heads/main').split()[0]


def ssh(script):
    prefix = "$ErrorActionPreference='Stop';$ProgressPreference='SilentlyContinue';[Console]::OutputEncoding=[Text.Encoding]::UTF8;\n"
    encoded = base64.b64encode((prefix + script).encode('utf-16-le')).decode('ascii')
    return call(['ssh.exe', *SSH, 'helios', 'powershell.exe', '-NoProfile', '-EncodedCommand', encoded], capture=True).stdout.strip()


def worker(run_id, action, *args):
    if not RUN_ID.fullmatch(run_id):
        raise ValueError('Invalid run ID')
    suffix = ' '.join("'" + str(arg) + "'" for arg in args)
    return ssh(f"& '{REMOTE}\\app\\runtime\\python\\python.exe' '{REMOTE}\\deployments\\{run_id}\\remote.py' '{action}' '{run_id}' {suffix}; if($LASTEXITCODE){{exit $LASTEXITCODE}}")


def public_check():
    with urlopen(API + '/admin/api/health', timeout=15) as response:
        if json.load(response).get('status') != 'ok':
            raise RuntimeError('Published dashboard health check failed')
    with urlopen(API + '/admin/', timeout=15) as response:
        if 'text/html' not in response.headers.get('Content-Type', ''):
            raise RuntimeError('Published dashboard did not return HTML')
    result = subprocess.run([*LAN_CURL, '--max-time', '15', API + '/v1/models'], capture_output=True, check=True)
    if not json.loads(result.stdout).get('data'):
        raise RuntimeError('Published API returned no models')
    print('Published dashboard and signed LAN API healthy', flush=True)


def public_smoke():
    for streaming in (False, True):
        payload = {'model': SMOKE_MODEL, 'messages': [{'role': 'user', 'content': 'Reply only OK.'}], 'stream': streaming}
        result = subprocess.run([*LAN_CURL, '--max-time', '180', '--no-buffer', '--json', '@-',
                                 API + '/v1/chat/completions'], input=json.dumps(payload).encode(),
                                capture_output=True, check=True)
        if streaming:
            events = [line[6:] for line in result.stdout.decode('utf-8').splitlines() if line.startswith('data: ')]
            if not events or events[-1] != '[DONE]':
                raise RuntimeError('Published inference stream did not complete')
            choices = [choice for event in events[:-1] for choice in json.loads(event).get('choices', [])]
            content = ''.join(choice.get('delta', {}).get('content') or '' for choice in choices)
        else:
            choices = json.loads(result.stdout).get('choices', [])
            content = ''.join(choice.get('message', {}).get('content') or '' for choice in choices)
        if not content.strip() or not any(choice.get('finish_reason') == 'stop' for choice in choices):
            raise RuntimeError('Published inference did not return content and a normal stop')
        print(f'Published {SMOKE_MODEL} {"SSE" if streaming else "JSON"} inference completed', flush=True)


def browser_environment():
    env = os.environ.copy()
    npm_root = Path(call(['npm.cmd', 'root', '-g'], capture=True).stdout.strip())
    playwright = Path(env.get('HEADLESS_BROWSER_PLAYWRIGHT_ROOT', npm_root / 'playwright'))
    chrome = Path(env.get('HEADLESS_BROWSER_EXECUTABLE', r'C:\Program Files\Google\Chrome\Application\chrome.exe'))
    if not chrome.is_file() or not (playwright / 'package.json').is_file():
        raise RuntimeError('Deployment browser check requires Chrome and Playwright on the development PC')
    if read_json(playwright / 'package.json')['version'] != '1.59.1':
        raise RuntimeError('Deployment browser check requires Playwright 1.59.1')
    env['HEADLESS_BROWSER_EXECUTABLE'] = str(chrome)
    env['HEADLESS_BROWSER_PLAYWRIGHT_ROOT'] = str(playwright)
    return env


def public_browser(run):
    evidence = run / 'browser'
    source = run / 'source'
    if source.is_dir():
        runner = source / BROWSER_RUNNER.relative_to(REPO)
        scenario = source / 'deploy/helios/browser-smoke.json'
        dashboard = source / 'dashboard'
    else:
        runner = BROWSER_RUNNER
        scenario = HERE / 'browser-smoke.json'
        dashboard = REPO / 'dashboard'
    call(['node.exe', runner, '--url', API + '/admin/', '--spec', scenario, '--out', evidence],
         cwd=dashboard, env=browser_environment())
    report = read_json(evidence / 'report.json')
    if report['status'] != 'passed' or report['documentStatus'] != 200 or report['pageErrors']:
        raise RuntimeError('Published dashboard browser smoke test failed')


def check(strict=True):
    head = repository()
    host = call(['ssh.exe', *SSH, 'helios', 'hostname'], capture=True).stdout.strip()
    if host != 'DESKTOP-4U4V5A8':
        raise RuntimeError('Unexpected SSH host')
    result = ssh(f"$r='{REMOTE}'; if(!(Test-Path -LiteralPath ($r+'\\app\\deploy\\apibond-live.py'))){{throw 'Missing native installation'}}; if(Test-Path -LiteralPath ($r+'\\deployments\\active.json')){{throw 'Deployment recovery pending'}}; Get-ScheduledTask -TaskName 'APIBond-Helios-Runtime','APIBond-Helios-Bridge','APIBond-Helios-Dashboard' | Select TaskName,State | ConvertTo-Json -Compress")
    print(result)
    public_check()
    if strict:
        clean()
    else:
        print('Current main', head)
        print('Checkout clean:', not bool(git('status', '--porcelain')))
    return head


def new_run(head):
    stamp = datetime.now(timezone.utc).strftime('%Y%m%dT%H%M%SZ')
    run_id = stamp + '-' + head[:12]
    run = RUNS / run_id
    run.mkdir(parents=True)
    print('Deployment ID:', run_id, flush=True)
    return run


@contextmanager
def local_lock():
    directory = RUNS.parent
    directory.mkdir(parents=True, exist_ok=True)
    with (directory / 'deploy.lock').open('a+b') as file:
        if file.tell() == 0:
            file.write(b'\0'); file.flush()
        file.seek(0)
        msvcrt.locking(file.fileno(), msvcrt.LK_NBLCK, 1)
        try:
            yield
        finally:
            file.seek(0)
            msvcrt.locking(file.fileno(), msvcrt.LK_UNLCK, 1)


def source_snapshot(run, head):
    archive = run / 'source.tar'
    call(['git', '-C', REPO, 'archive', '--format=tar', '--output=' + str(archive), head])
    source = run / 'source'
    source.mkdir()
    with tarfile.open(archive) as tar:
        tar.extractall(source, filter='data')
    return source


def tool_versions():
    versions = {name: call([exe, flag], capture=True).stdout.strip() for name, exe, flag in (
        ('rust', 'rustc', '-V'), ('cargo', 'cargo', '-V'), ('node', 'node.exe', '-v'),
        ('npm', 'npm.cmd', '-v'), ('python', sys.executable, '--version'))}
    for name, expected in TOOLCHAIN.items():
        actual = versions[name]
        if (actual.split(' (')[0] if name in ('rust', 'cargo') else actual) != expected:
            raise RuntimeError(f'Unexpected {name} version: {actual}; expected {expected}')
    return versions


def build(run, source, metadata):
    env = os.environ.copy()
    env['PYTHONUTF8'] = '1'
    env['PYTHONDONTWRITEBYTECODE'] = '1'
    target = REPO / 'target/helios-deploy'
    env['CARGO_TARGET_DIR'] = str(target)
    logs = run / 'logs'
    logs.mkdir()
    with (run / 'toolchain.json').open('w', encoding='utf-8') as file:
        json.dump(tool_versions(), file, indent=2)
    call(['cargo', 'fmt', '--all', '--check'], source, env, log=logs / 'rust-format.log')
    call(['cargo', 'clippy', '--locked', '--workspace', '--all-targets', '--', '-D', 'warnings'], source, env, log=logs / 'rust-clippy.log')
    call(['cargo', 'test', '--locked', '--workspace'], source, env, log=logs / 'rust-tests.log')
    call(['cargo', 'build', '--locked', '--release', '-p', 'apibond-gateway', '-p', 'apibond-worker'], source, env, log=logs / 'rust-build.log')
    dashboard = source / 'dashboard'
    call(['npm.cmd', 'ci', '--include=dev', '--no-audit', '--no-fund'], dashboard, env, log=logs / 'npm-ci.log')
    bash = Path(shutil.which('git.exe')).parent.parent / 'bin/bash.exe'
    for script, extra in (
        ('check-architecture.sh', []),
        ('check-compose.sh', []),
        ('check-docs.sh', ['--include-apps']),
        ('check-i18n.sh', []),
    ):
        call([bash, 'scripts/checks/' + script, *extra], dashboard, env, log=logs / (Path(script).stem + '.log'))
    call(['npm.cmd', 'run', 'lint'], dashboard, env, log=logs / 'dashboard-lint.log')
    call(['npm.cmd', 'run', 'test'], dashboard, env, log=logs / 'dashboard-tests.log')
    call(['npm.cmd', 'run', 'build'], dashboard, env, log=logs / 'dashboard-build.log')
    call([sys.executable, '-m', 'unittest', 'discover', '-s', 'dashboard/host', '-p', 'test_*.py'], source, env, log=logs / 'host-tests.log')
    call([sys.executable, 'dashboard/host/supervision/web/test_check.py'], source, env, log=logs / 'monitor-tests.log')
    call([sys.executable, '-m', 'unittest', 'discover', '-s', 'deploy/helios', '-p', 'test_pipeline.py'], source, env, log=logs / 'pipeline-tests.log')
    git_url, revision = ruvent_revision(source)
    installation = run / 'ruvent'
    call(['cargo', 'install', '--git', git_url, '--rev', revision, '--locked', '--root', installation, 'ruvent-server'], source, env, log=logs / 'ruvent-build.log')
    binary_dir = target / 'release'
    binaries = {BINARIES[0]: binary_dir / BINARIES[0], BINARIES[1]: binary_dir / BINARIES[1], BINARIES[2]: installation / 'bin' / BINARIES[2]}
    metadata['ruventRevision'] = revision
    metadata['toolchain'] = read_json(run / 'toolchain.json')
    package(run / 'payload', run / 'release.zip', metadata, binaries, source / 'deploy', dashboard / 'host', dashboard / 'apps/dashboard/dist')


def ruvent_revision(source):
    lock = tomllib.loads((source / 'Cargo.lock').read_text(encoding='utf-8'))
    manifest = tomllib.loads((source / 'Cargo.toml').read_text(encoding='utf-8'))
    declared = manifest['workspace']['dependencies']['ruvent-server']
    locked = {p['source'] for p in lock['package'] if p['name'] in ('ruvent', 'ruvent-client', 'ruvent-contract',
                                                                   'ruvent-protocol', 'ruvent-proxy', 'ruvent-server')}
    if len(locked) != 1:
        raise RuntimeError('Ruvent packages must share one locked Git revision')
    url, revision = locked.pop().removeprefix('git+').split('#')
    git_url, _, selector = url.partition('?')
    if git_url != declared['git'] or selector != 'tag=' + declared['tag']:
        raise RuntimeError('Ruvent server declaration differs from locked client revision')
    return git_url, revision


def read_json(path):
    return json.loads(path.read_bytes())


def prepare_remote(run, rehearsal=False):
    source = f"$r='{REMOTE}'; if($env:COMPUTERNAME -ne 'DESKTOP-4U4V5A8'){{throw 'Wrong host'}}; $d=Join-Path $r 'deployments'; if(!(Test-Path -LiteralPath $d)){{New-Item -ItemType Directory -Path $d | Out-Null}}; if((Get-Item -LiteralPath $d).Attributes -band [IO.FileAttributes]::ReparsePoint){{throw 'Unexpected deployments path'}}; New-Item -ItemType Directory -Path (Join-Path $d '{run.name}') | Out-Null"
    ssh(source)
    destination = f'helios:{REMOTE_SCP}/deployments/{run.name}/'
    scripts = HERE if rehearsal else run / 'source/deploy/helios'
    files = [scripts / 'remote.py', scripts / 'artifact.py', scripts / 'Recover-Deployment.ps1']
    if not rehearsal:
        files.append(run / 'release.zip')
    call(['scp.exe', '-q', *SSH, *files, destination])
    if rehearsal:
        sha = worker(run.name, 'export').splitlines()[-1]
        call(['scp.exe', '-q', *SSH, destination + 'release.zip', run / 'release.zip'])
        if digest(run / 'release.zip') != sha:
            raise RuntimeError('Rehearsal export digest mismatch')
        call(['scp.exe', '-q', *SSH, run / 'release.zip', destination])
    sha = digest(run / 'release.zip')
    write_json(run / 'artifact.json', {'runId': run.name, 'sha256': sha})
    worker(run.name, 'prepare', sha)
    ssh(f"Start-ScheduledTask -TaskName 'APIBond-Deploy-{run.name}'")


def resume(run_id):
    if not RUN_ID.fullmatch(run_id):
        raise ValueError('Invalid resume ID')
    deadline = time.monotonic() + 45 * 60
    last_phase = None
    started = False
    while time.monotonic() < deadline:
        try:
            status = json.loads(ssh(f"Get-Content -LiteralPath '{REMOTE}\\deployments\\{run_id}\\status.json' -Raw -Encoding UTF8"))
        except (OSError, ValueError, subprocess.CalledProcessError):
            time.sleep(5)
            continue
        phase = status.get('phase', status['status'])
        if phase != last_phase:
            print('Helios deployment:', phase, flush=True)
            last_phase = phase
        if status['status'] == 'prepared' and not started:
            ssh(f"$task=Get-ScheduledTask -TaskName 'APIBond-Deploy-{run_id}'; if($task.Actions.Arguments -notlike '*deployments\\{run_id}\\remote.py*'){{throw 'Unexpected deployment task'}}; if($task.State -ne 'Running'){{Start-ScheduledTask -InputObject $task}}")
            started = True
        if status['status'] in ('success', 'failed', 'rolled-back'):
            local = RUNS / run_id
            local.mkdir(parents=True, exist_ok=True)
            write_json(local / 'result.json', status)
            if status['status'] != 'success':
                raise RuntimeError(f'Deployment {status["status"]}; inspect {run_id} on Helios')
            acceptance = {'runId': run_id, 'status': 'running'}
            write_json(local / 'acceptance.json', acceptance)
            try:
                public_check()
                acceptance.update(dashboard='ok', models='ok')
                public_smoke()
                acceptance.update(json='ok', sse='ok')
                public_browser(local)
                acceptance.update(browser='ok', status='passed')
            except Exception:
                acceptance['status'] = 'failed'
                raise
            finally:
                write_json(local / 'acceptance.json', acceptance)
            print(json.dumps(status, ensure_ascii=False, indent=2))
            return
        if status['status'] == 'needs-recovery' and status.get('attempts', 0) >= 3:
            raise RuntimeError('Activation needs recovery; review the remote journal without restoring data')
        time.sleep(5)
    raise RuntimeError(f'Deployment continues or needs recovery: resume {run_id}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument('--check-only', action='store_true')
    modes.add_argument('--resume-run')
    modes.add_argument('--rehearse', action='store_true', help='repackage and redeploy identical installed code')
    args = parser.parse_args()
    if args.resume_run:
        resume(args.resume_run)
        return
    with local_lock():
        head = check(strict=not (args.check_only or args.rehearse))
        if args.check_only:
            return
        browser_environment()
        if args.rehearse:
            run = new_run(uuid4().hex)
            prepare_remote(run, rehearsal=True)
        else:
            run = new_run(head)
            source = source_snapshot(run, head)
            version = tomllib.loads((source / 'Cargo.toml').read_text(encoding='utf-8'))['workspace']['package']['version']
            build(run, source, {'runId': run.name, 'kind': 'source', 'revision': head, 'version': version})
            if repository() != head:
                raise RuntimeError('Local main advanced during build; rebuild the new revision')
            clean()
            call(['git', '-C', REPO, 'push', 'origin', 'main'])
            if upstream_head() != head:
                raise RuntimeError('Published main differs from tested HEAD')
            prepare_remote(run)
        resume(run.name)


if __name__ == '__main__':
    try:
        main()
    except (OSError, RuntimeError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(str(error))
