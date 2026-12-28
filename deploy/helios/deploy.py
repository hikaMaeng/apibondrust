"""Prepare a tested main revision, or activate a verified GF candidate."""

import argparse
import base64
from functools import cache
import json
import msvcrt
import os
import re
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import time
import tomllib
from concurrent.futures import ThreadPoolExecutor
from zipfile import BadZipFile, ZipFile
from datetime import datetime, timezone
from contextlib import contextmanager
from urllib.request import urlopen
from uuid import uuid4

from artifact import BINARIES, RUN_ID, digest, package, write_json


HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
RUNS = REPO / 'work/helios-deploy/runs'
CANDIDATE = RUNS.parent / 'gf-candidate.json'
REMOTE = r'C:\Users\Public\Desktop\APIBond'
REMOTE_SCP = Path(REMOTE).as_posix()
SSH = ['-i', str(Path.home() / '.ssh/id_ed25519'), '-o', 'IdentitiesOnly=yes', '-o', 'BatchMode=yes', '-o', 'StrictHostKeyChecking=yes', '-o', 'ConnectTimeout=10', '-o', 'ServerAliveInterval=15', '-o', 'ServerAliveCountMax=3']
API = 'https://apibond.neurondev.net'
LAN_API = 'http://192.168.0.128:18180'
CURL = ['curl.exe', '--disable', '-sS', '--noproxy', '*']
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
    return call(['ssh.exe', *SSH, 'gf', 'powershell.exe', '-NoProfile', '-EncodedCommand', encoded], capture=True).stdout.strip()


def worker(run_id, action, *args, scripts=None):
    if not RUN_ID.fullmatch(run_id):
        raise ValueError('Invalid run ID')
    if any(not re.fullmatch('[0-9a-f]{64}', arg) for arg in args):
        raise ValueError('Invalid release hash')
    folder = f'{REMOTE}\\deployments\\{run_id}'
    guards = ''
    for name in ('remote.py', 'artifact.py', 'Recover-Deployment.ps1'):
        if scripts is not None:
            guards += f"if((Get-FileHash -LiteralPath '{folder}\\{name}' -Algorithm SHA256).Hash -ne '{digest(scripts / name)}'){{throw 'Deployment script mismatch'}};"
    suffix = ' '.join(args)
    try:
        return ssh(guards + f"& '{REMOTE}\\app\\runtime\\python\\python.exe' '{folder}\\remote.py' '{action}' '{run_id}' {suffix}; if($LASTEXITCODE){{exit $LASTEXITCODE}}")
    except subprocess.CalledProcessError as error:
        raise RuntimeError(f'GF {action} failed for {run_id}: {(error.stderr or "")[-700:]}') from error


def domain_token_required():
    # Rust recomputes the enabled flag from the token map on load. Keep
    # credentials and token metadata on GF, even on a JSON parsing failure.
    result = ssh(rf"""
try {{
    $live = '{REMOTE}\app\work\live'
    $mode = (Get-Content -LiteralPath "$live\apibond.json" -Encoding UTF8 -Raw | ConvertFrom-Json).inbound_auth.mode
    if($mode -notin 'none','keys'){{throw 'Invalid inbound authentication mode'}}
    $managed = $false
    $path = "$live\.apibond\tokens.json"
    if(Test-Path -LiteralPath $path){{
        $tokens = (Get-Content -LiteralPath $path -Encoding UTF8 -Raw | ConvertFrom-Json).tokens
        if($tokens -isnot [pscustomobject]){{throw 'Invalid token settings'}}
        $managed = @($tokens.PSObject.Properties).Count -gt 0
    }}
    [bool]($managed -or $mode -eq 'keys')
}} catch {{throw 'Cannot read GF token policy'}}
""")
    if result not in ('True', 'False'):
        raise RuntimeError('Cannot determine GF token policy')
    return result == 'True'


def anonymous_models(base, expected):
    result = subprocess.run([*CURL, '--max-time', '15', '--write-out', r'\n%{http_code}',
                             base + '/v1/models'], capture_output=True, check=True)
    body, _, code = result.stdout.rpartition(b'\n')
    status = int(code)
    if status not in expected:
        raise RuntimeError(f'Anonymous {base}/v1/models returned HTTP {status}, expected {expected}')
    payload = json.loads(body)
    if status == 401:
        if payload.get('error', {}).get('type') != 'authentication_error':
            raise RuntimeError('Domain authentication error did not come from the gateway')
    elif not isinstance(payload.get('data'), list) or not payload['data']:
        raise RuntimeError(f'{base} returned no models')
    return status


def public_check(*, preflight=False):
    with urlopen(API + '/admin/api/health', timeout=15) as response:
        if json.load(response).get('status') != 'ok':
            raise RuntimeError('Published dashboard health check failed')
    with urlopen(API + '/admin/', timeout=15) as response:
        if 'text/html' not in response.headers.get('Content-Type', ''):
            raise RuntimeError('Published dashboard did not return HTML')
    lan = anonymous_models(LAN_API, (200,))
    # Preparation can run against the previous version. Acceptance and
    # standalone checks always enforce the configured domain policy.
    required = None if preflight else domain_token_required()
    expected = (200, 401) if preflight else ((401,) if required else (200,))
    domain = anonymous_models(API, expected)
    print(f'Dashboard healthy, LAN models HTTP {lan}, anonymous HTTPS models HTTP {domain}', flush=True)
    return {'lanModelsStatus': lan, 'domainModelsStatus': domain, 'domainTokenRequired': required}


def public_smoke():
    for streaming in (False, True):
        payload = {'model': SMOKE_MODEL, 'messages': [{'role': 'user', 'content': 'Reply only OK.'}], 'stream': streaming}
        result = subprocess.run([*CURL, '--fail', '--max-time', '180', '--no-buffer', '--json', '@-',
                                 LAN_API + '/v1/chat/completions'], input=json.dumps(payload).encode(),
                                capture_output=True, check=True)
        if streaming:
            events = [line[6:] for line in result.stdout.decode('utf-8').splitlines() if line.startswith('data: ')]
            if not events or events[-1] != '[DONE]':
                raise RuntimeError('Direct LAN inference stream did not complete')
            choices = [choice for event in events[:-1] for choice in json.loads(event).get('choices', [])]
            content = ''.join(choice.get('delta', {}).get('content') or '' for choice in choices)
        else:
            choices = json.loads(result.stdout).get('choices', [])
            content = ''.join(choice.get('message', {}).get('content') or '' for choice in choices)
        if not content.strip() or not any(choice.get('finish_reason') == 'stop' for choice in choices):
            raise RuntimeError('Direct LAN inference did not return content and a normal stop')
        print(f'Direct LAN {SMOKE_MODEL} {"SSE" if streaming else "JSON"} inference completed', flush=True)


@cache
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


def check(strict=True, *, preflight=False):
    head = repository()
    result = ssh(f"if($env:COMPUTERNAME -ne 'DESKTOP-2G4A3A8'){{throw 'Unexpected SSH host'}}; $r='{REMOTE}'; if(!(Test-Path -LiteralPath ($r+'\\app\\deploy\\apibond-live.py'))){{throw 'Missing native installation'}}; if(Test-Path -LiteralPath ($r+'\\deployments\\active.json')){{throw 'Deployment recovery pending'}}; Get-ScheduledTask -TaskName 'APIBond-GF-Runtime','APIBond-GF-Bridge','APIBond-GF-Dashboard' | Select TaskName,State | ConvertTo-Json -Compress")
    print(result)
    public_check(preflight=preflight)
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


def native_inputs(revision):
    # Keep new root files (including .cargo configuration) in the cache key.
    tree = git('ls-tree', '-r', revision)
    return [line for line in tree.splitlines() if not line.split('\t', 1)[1].startswith(
        ('dashboard/', 'deploy/helios/', 'deploy/ruvent_recovery.py', 'deploy/README.md', 'tests/plans/', 'tests/reports/', 'docs/'))]


def prior_binaries(metadata):
    """Reuse only a release that passed production acceptance on this PC."""
    if any(key.startswith(('RUST', 'CARGO_')) and key != 'CARGO_TARGET_DIR' for key in os.environ):
        return None
    for receipt in sorted(RUNS.glob('*/acceptance.json'), reverse=True):
        previous = receipt.parent
        if not RUN_ID.fullmatch(previous.name):
            continue
        try:
            accepted = read_json(receipt)
            result = read_json(previous / 'result.json')
            artifact = read_json(previous / 'artifact.json')
            if (accepted['status'] != 'passed' or result['status'] != 'success'
                    or any(item['runId'] != previous.name for item in (accepted, result, artifact))):
                continue
            archive = previous / 'release.zip'
            if digest(archive) != artifact['sha256']:
                return None
            with ZipFile(archive) as bundle:
                old = json.loads(bundle.read('release.json'))
            if old['kind'] != 'source':
                continue
            if (old['runId'] != previous.name or old['revision'] != result['revision']
                    or old['toolchain'] != metadata['toolchain']
                    or old['ruventRevision'] != metadata['ruventRevision']
                    or old.get('nativeRecipe', 1) != metadata['nativeRecipe']
                    or native_inputs(old['revision']) != native_inputs(metadata['revision'])):
                return None
            binaries = {name: previous / 'payload/binaries' / name for name in BINARIES}
            if any(digest(path) != old['files']['binaries/' + name]['sha256'] for name, path in binaries.items()):
                return None
            metadata['nativeFrom'] = previous.name
            return binaries
        except (OSError, ValueError, KeyError, BadZipFile, subprocess.CalledProcessError):
            return None
    return None


def build(run, source, metadata, rebuild=False):
    env = os.environ.copy()
    env['PYTHONUTF8'] = '1'
    env['PYTHONDONTWRITEBYTECODE'] = '1'
    target = Path(os.environ.get('APIBOND_CARGO_TARGET_DIR', REPO / 'target/helios-deploy')).resolve()
    env['CARGO_TARGET_DIR'] = str(target)
    logs = run / 'logs'
    logs.mkdir()
    metadata['toolchain'] = tool_versions()
    write_json(run / 'toolchain.json', metadata['toolchain'])
    git_url, revision = ruvent_revision(source)
    # Increment nativeRecipe when changing the native release commands or build environment.
    metadata.update(ruventRevision=revision, nativeRecipe=1)
    with ThreadPoolExecutor(max_workers=2) as pool:
        web = pool.submit(build_dashboard, source, env, logs)
        binaries = build_native(run, source, env, logs, target, git_url, metadata, rebuild)
        web.result()
    dashboard = source / 'dashboard'
    package(run / 'payload', run / 'release.zip', metadata, binaries, source / 'deploy', dashboard / 'host', dashboard / 'apps/dashboard/dist')


def build_native(run, source, env, logs, target, git_url, metadata, rebuild):
    call(['cargo', 'fmt', '--all', '--check'], source, env, log=logs / 'rust-format.log')
    call(['cargo', 'clippy', '--locked', '--workspace', '--all-targets', '--', '-D', 'warnings'], source, env, log=logs / 'rust-clippy.log')
    call(['cargo', 'test', '--locked', '--workspace'], source, env, log=logs / 'rust-tests.log')
    cached = None if rebuild else prior_binaries(metadata)
    if cached:
        print('Verified native binaries from', metadata['nativeFrom'], flush=True)
        write_json(logs / 'native-reuse.json', {'from': metadata['nativeFrom']})
        return cached
    call(['cargo', 'build', '--locked', '--release', '-p', 'apibond-gateway', '-p', 'apibond-worker'], source, env, log=logs / 'rust-build.log')
    installation = run / 'ruvent'
    call(['cargo', 'install', '--git', git_url, '--rev', metadata['ruventRevision'], '--locked', '--root', installation, 'ruvent-server'], source, env, log=logs / 'ruvent-build.log')
    return {name: (installation / 'bin' if name == BINARIES[2] else target / 'release') / name for name in BINARIES}


def build_dashboard(source, env, logs):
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
    source = f"$r='{REMOTE}'; if($env:COMPUTERNAME -ne 'DESKTOP-2G4A3A8'){{throw 'Wrong host'}}; $d=Join-Path $r 'deployments'; if(!(Test-Path -LiteralPath $d)){{New-Item -ItemType Directory -Path $d | Out-Null}}; if((Get-Item -LiteralPath $d).Attributes -band [IO.FileAttributes]::ReparsePoint){{throw 'Unexpected deployments path'}}; New-Item -ItemType Directory -Path (Join-Path $d '{run.name}') | Out-Null"
    ssh(source)
    destination = f'gf:{REMOTE_SCP}/deployments/{run.name}/'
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
    worker(run.name, 'prepare', sha, scripts=scripts)
    return sha


def ensure_current(head):
    if upstream_head() != head or repository() != head:
        raise RuntimeError('Local and published main must match the prepared revision')
    clean()


def candidate(head, activate=False):
    if not CANDIDATE.is_file():
        raise RuntimeError('No candidate. Run -Prepare first')
    saved = read_json(CANDIDATE)
    run_id = saved['runId']
    if not RUN_ID.fullmatch(run_id) or saved['revision'] != head or not run_id.endswith('-' + head[:12]):
        raise RuntimeError('Candidate does not match main. Run -Prepare first')
    run = RUNS / run_id
    if read_json(run / 'artifact.json') != {'runId': run_id, 'sha256': saved['sha256']} or digest(run / 'release.zip') != saved['sha256']:
        raise RuntimeError('Local release differs from the prepared candidate')
    with ZipFile(run / 'release.zip') as bundle:
        manifest = json.loads(bundle.read('release.json'))
    if manifest['runId'] != run_id or manifest['revision'] != head or manifest['kind'] != 'source':
        raise RuntimeError('Candidate manifest mismatch')
    ensure_current(head)
    print('Deployment ID:', run_id, flush=True)
    result = worker(run_id, 'activate' if activate else 'check', saved['sha256'],
                    scripts=run / 'source/deploy/helios')
    print(result, flush=True)
    return run


def prepare(head, rebuild):
    started = time.monotonic()
    if not rebuild and CANDIDATE.is_file():
        saved = read_json(CANDIDATE)
        if saved['revision'] == head and RUN_ID.fullmatch(saved['runId']) and not (RUNS / saved['runId'] / 'result.json').exists():
            return candidate(head)
    if check(preflight=True) != head:
        raise RuntimeError('Local main changed before preparation')
    run = new_run(head)
    source = source_snapshot(run, head)
    version = tomllib.loads((source / 'Cargo.toml').read_text(encoding='utf-8'))['workspace']['package']['version']
    build(run, source, {'runId': run.name, 'kind': 'source', 'revision': head, 'version': version}, rebuild)
    built = time.monotonic()
    if repository() != head:
        raise RuntimeError('Local main advanced during build; rebuild the new revision')
    clean()
    call(['git', '-C', REPO, 'push', 'origin', head + ':refs/heads/main'])
    ensure_current(head)
    published = time.monotonic()
    sha = prepare_remote(run)
    ensure_current(head)
    write_json(run / 'preparation.json', {'buildAndChecksSeconds': round(built - started, 2),
                                         'publishSeconds': round(published - built, 2),
                                         'stageAndVerifySeconds': round(time.monotonic() - published, 2)})
    write_json(CANDIDATE, {'runId': run.name, 'revision': head, 'sha256': sha})
    print('Prepared', run.name, head, flush=True)
    return run


def resume(run_id, start_time=None):
    if start_time is None:
        start_time = time.monotonic()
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
            print('GF deployment:', phase, flush=True)
            last_phase = phase
        if status['runId'] != run_id:
            raise RuntimeError('Deployment status ID mismatch')
        if status['status'] == 'prepared':
            raise RuntimeError('Candidate has not been activated. Use the deployment command without options')
        if status['status'] == 'queued' and not started:
            ssh(f"$task=Get-ScheduledTask -TaskName 'APIBond-Deploy-{run_id}'; if($task.Actions.Arguments -notlike '*deployments\\{run_id}\\remote.py*'){{throw 'Unexpected deployment task'}}; if($task.State -ne 'Running'){{Start-ScheduledTask -InputObject $task}}")
            started = True
            continue
        if status['status'] in ('success', 'failed', 'rolled-back'):
            local = RUNS / run_id
            local.mkdir(parents=True, exist_ok=True)
            write_json(local / 'result.json', status)
            if status['status'] != 'success':
                raise RuntimeError(f'Deployment {status["status"]}; inspect {run_id} on GF')
            acceptance = {'runId': run_id, 'status': 'running'}
            write_json(local / 'acceptance.json', acceptance)
            try:
                acceptance.update(public_check())
                acceptance.update(dashboard='ok', models='ok', publicSeconds=round(time.monotonic() - start_time, 2))
                with ThreadPoolExecutor(max_workers=2) as pool:
                    browser = pool.submit(public_browser, local)
                    public_smoke()
                    browser.result()
                acceptance.update(json='ok', sse='ok', inferenceBase=LAN_API)
                acceptance.update(browser='ok', status='passed')
            except Exception:
                acceptance['status'] = 'failed'
                raise
            finally:
                acceptance['elapsedSeconds'] = round(time.monotonic() - start_time, 2)
                write_json(local / 'acceptance.json', acceptance)
            print(json.dumps(status, ensure_ascii=False, indent=2))
            return
        if status['status'] == 'needs-recovery' and status.get('attempts', 0) >= 3:
            raise RuntimeError('Activation needs recovery; review the remote journal without restoring data')
        time.sleep(5 if phase == 'waiting-for-idle' else 1)
    raise RuntimeError(f'Deployment continues or needs recovery: resume {run_id}')


def main():
    start = time.monotonic()
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument('--prepare', action='store_true')
    modes.add_argument('--check-candidate', action='store_true')
    parser.add_argument('--rebuild', action='store_true')
    modes.add_argument('--check-only', action='store_true')
    modes.add_argument('--resume-run')
    modes.add_argument('--rehearse', action='store_true', help='repackage and redeploy identical installed code')
    args = parser.parse_args()
    if args.rebuild and not args.prepare:
        parser.error('-Rebuild requires -Prepare')
    with local_lock():
        if args.resume_run:
            resume(args.resume_run, start)
            return
        if args.check_only:
            check(strict=False)
            return
        browser_environment()
        if args.rehearse:
            check(strict=False)
            run = new_run(uuid4().hex)
            sha = prepare_remote(run, rehearsal=True)
            worker(run.name, 'activate', sha, scripts=HERE)
        else:
            head = repository()
            clean()
            if args.prepare:
                run = prepare(head, args.rebuild)
                print(f'Preparation: {time.monotonic() - start:.2f}s')
                return
            if not args.check_candidate and check(preflight=True) != head:
                raise RuntimeError('Local main changed before activation')
            run = candidate(head, activate=not args.check_candidate)
            if args.check_candidate:
                print(f'Candidate check: {time.monotonic() - start:.2f}s')
                return
        resume(run.name, start)


if __name__ == '__main__':
    try:
        main()
    except (OSError, RuntimeError, ValueError, KeyError, BadZipFile, subprocess.CalledProcessError) as error:
        sys.exit(str(error))
