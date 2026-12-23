"""Native release archive format shared by the development and deployment hosts."""

from hashlib import file_digest
import json
from pathlib import Path, PurePosixPath
import re
import shutil
import stat
import time
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo


BINARIES = ('apibond-gateway.exe', 'apibond-worker.exe', 'ruvent-server.exe')
MANAGERS = ('apibond-live.py', 'ruvent_recovery.py')
RUN_ID = re.compile(r'^\d{8}T\d{6}Z-[0-9a-f]{12}$')


def digest(path):
    with Path(path).open('rb') as stream:
        return file_digest(stream, 'sha256').hexdigest()


def write_json(path, value):
    path = Path(path)
    temporary = path.with_suffix(path.suffix + '.tmp')
    temporary.write_text(json.dumps(value, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')
    for attempt in range(20):
        try:
            temporary.replace(path)
            return
        except PermissionError:
            if attempt == 19:
                raise
            time.sleep(0.1)


def safe_name(name):
    path = PurePosixPath(name)
    if str(path) != name or path.is_absolute() or '\\' in name or ':' in name or any(p in ('', '.', '..') for p in path.parts):
        raise ValueError(f'Unsafe archive member: {name}')
    if len(path.parts) < 2 or path.parts[0] not in ('binaries', 'manager', 'host', 'web'):
        raise ValueError(f'Unexpected archive member: {name}')
    if path.parts[0] == 'binaries' and (len(path.parts) != 2 or path.name not in (*BINARIES, 'binaries.json')):
        raise ValueError(f'Unexpected binary: {name}')
    if path.parts[0] == 'manager' and (len(path.parts) != 2 or path.name not in MANAGERS):
        raise ValueError(f'Unexpected manager file: {name}')
    if any(p.startswith('.') or p in ('__pycache__', 'node_modules', 'data') for p in path.parts):
        raise ValueError(f'Runtime data or hidden file in artifact: {name}')
    return path


def catalog(directory):
    directory = Path(directory)
    return {
        path.relative_to(directory).as_posix(): {'sha256': digest(path), 'bytes': path.stat().st_size}
        for path in sorted(directory.rglob('*')) if path.is_file()
    }


def package(directory, archive, metadata, binaries, manager, host, web):
    directory = Path(directory)
    directory.mkdir(parents=True, exist_ok=False)
    (directory / 'binaries').mkdir()
    (directory / 'manager').mkdir()
    for name in BINARIES:
        shutil.copy2(binaries[name], directory / 'binaries' / name)
    write_json(directory / 'binaries/binaries.json', {name: digest(directory / 'binaries' / name) for name in BINARIES})
    for name in MANAGERS:
        shutil.copy2(Path(manager) / name, directory / 'manager' / name)
    shutil.copytree(host, directory / 'host', ignore=shutil.ignore_patterns('__pycache__', '*.pyc', 'test_*.py', 'tests'))
    shutil.copytree(web, directory / 'web')
    files = catalog(directory)
    for name in files:
        safe_name(name)
    manifest = {'schema': 1, **metadata, 'files': files}
    write_json(directory / 'release.json', manifest)
    with ZipFile(archive, 'x', ZIP_DEFLATED, compresslevel=4) as bundle:
        for path in sorted(directory.rglob('*')):
            if path.is_file():
                info = ZipInfo(path.relative_to(directory).as_posix(), date_time=(1980, 1, 1, 0, 0, 0))
                info.compress_type = ZIP_DEFLATED
                with path.open('rb') as source, bundle.open(info, 'w', force_zip64=True) as target:
                    shutil.copyfileobj(source, target, 1024 * 1024)
    return manifest


def unpack(archive, directory, expected_sha, run_id):
    if not RUN_ID.fullmatch(run_id) or digest(archive) != expected_sha.lower():
        raise ValueError('Artifact hash or run ID mismatch')
    directory = Path(directory)
    if directory.exists():
        raise FileExistsError(directory)
    with ZipFile(archive) as bundle:
        infos = bundle.infolist()
        names = [info.filename for info in infos]
        if len({name.lower() for name in names}) != len(names) or 'release.json' not in names:
            raise ValueError('Invalid archive inventory')
        manifest = json.loads(bundle.read('release.json'))
        if manifest.get('schema') != 1 or manifest.get('runId') != run_id:
            raise ValueError('Release metadata mismatch')
        if manifest.get('kind') not in ('source', 'rehearsal'):
            raise ValueError('Invalid release kind')
        if manifest['kind'] == 'source' and not re.fullmatch(r'[0-9a-f]{40}', manifest.get('revision', '')):
            raise ValueError('Source revision missing')
        files = manifest['files']
        if set(names) != set(files) | {'release.json'}:
            raise ValueError('Artifact inventory differs from manifest')
        for info in infos:
            if info.filename != 'release.json':
                safe_name(info.filename)
                if info.file_size != files[info.filename]['bytes']:
                    raise ValueError('Artifact file size differs')
            if info.is_dir() or stat.S_ISLNK(info.external_attr >> 16):
                raise ValueError('Unexpected archive directory or link')
        for required in (*('binaries/' + name for name in (*BINARIES, 'binaries.json')),
                         *('manager/' + name for name in MANAGERS), 'host/bridge.py',
                         'host/runtime.py', 'host/supervision/native/watch.py', 'web/server/index.js', 'web/front/index.html'):
            if required not in files:
                raise ValueError(f'Missing release file: {required}')
        directory.mkdir()
        for info in infos:
            target = directory.joinpath(*PurePosixPath(info.filename).parts)
            target.parent.mkdir(parents=True, exist_ok=True)
            with bundle.open(info) as source, target.open('xb') as output:
                shutil.copyfileobj(source, output, 1024 * 1024)
    verify_tree(directory, manifest)
    return manifest


def verify_tree(directory, manifest):
    actual = catalog(directory)
    actual.pop('release.json', None)
    if actual != manifest['files']:
        raise ValueError('Extracted artifact file hashes differ')
    expected = json.loads((Path(directory) / 'binaries/binaries.json').read_bytes())
    if expected != {name: digest(Path(directory) / 'binaries' / name) for name in BINARIES}:
        raise ValueError('Native binary manifest mismatch')
