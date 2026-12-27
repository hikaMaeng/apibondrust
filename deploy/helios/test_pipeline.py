import json
from contextlib import contextmanager
from pathlib import Path
import tempfile
import unittest
from unittest.mock import Mock, patch

import artifact
import deploy
import remote


class ReleasePipelineTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.run_id = '20261223T000000Z-0123456789ab'

    def fixture(self):
        package = self.root / 'inputs'
        files = ['bin/' + name for name in artifact.BINARIES]
        files += ['manager/' + name for name in artifact.MANAGERS]
        files += ['host/bridge.py', 'host/runtime.py', 'host/supervision/native/watch.py',
                  'web/front/index.html', 'web/server/index.js']
        for filename in files:
            path = package / filename
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(filename, encoding='utf-8')
        archive = self.root / 'release.zip'
        metadata = {'runId': self.run_id, 'revision': 'a' * 40, 'version': '0.1.1', 'kind': 'source'}
        artifact.package(self.root / 'payload', archive, metadata,
                         {name: package / 'bin' / name for name in artifact.BINARIES},
                         package / 'manager', package / 'host', package / 'web')
        return archive

    def test_archive_verifies_exact_contents_and_run(self):
        archive = self.fixture()
        extracted = self.root / 'extracted'
        manifest = artifact.unpack(archive, extracted, artifact.digest(archive), self.run_id)
        self.assertEqual(manifest['revision'], 'a' * 40)
        self.assertEqual(artifact.digest(extracted / 'binaries/apibond-gateway.exe'),
                         manifest['files']['binaries/apibond-gateway.exe']['sha256'])
        with self.assertRaises(ValueError):
            artifact.unpack(archive, self.root / 'bad', '0' * 64, self.run_id)
        (extracted / 'web/front/index.html').write_text('changed', encoding='utf-8')
        with self.assertRaises(ValueError):
            artifact.verify_tree(extracted, manifest)

    def test_path_guards(self):
        for name in ('../escape', 'host/../../escape', 'C:/file', 'web\\secret', 'manager/admin-token.dpapi', 'web/data/login.sqlite'):
            with self.subTest(name=name), self.assertRaises(ValueError):
                artifact.safe_name(name)

    def test_status_replacement_retries_a_windows_reader_conflict(self):
        state = self.root / 'status.json'
        state.write_text('{"status":"prepared"}', encoding='utf-8')
        replace = Path.replace
        attempts = []

        def contested(source, target):
            attempts.append(source)
            if len(attempts) == 1:
                raise PermissionError('sharing violation')
            return replace(source, target)

        with patch.object(Path, 'replace', contested):
            artifact.write_json(state, {'status': 'success'})
        self.assertEqual(json.loads(state.read_text(encoding='utf-8')), {'status': 'success'})
        self.assertEqual(len(attempts), 2)

    def test_runtime_snapshot_is_read_under_manager_lock(self):
        events = []

        class Manager:
            @contextmanager
            def locked(self, path):
                events.append('lock')
                yield
                events.append('unlock')

            def Runtime(self, path):
                events.append('read')
                return 'runtime'

        with patch.object(remote, 'manager', return_value=Manager()):
            self.assertEqual(remote.runtime(), 'runtime')
        self.assertEqual(events, ['lock', 'read', 'unlock'])

    def test_ruvent_server_uses_the_locked_client_revision(self):
        source = self.root / 'source'
        source.mkdir()
        manifest = source / 'Cargo.toml'
        manifest.write_text('[workspace.dependencies]\nruvent-server = { git = "https://example.com/ruvent.git", tag = "v1" }\n', encoding='utf-8')
        lock = source / 'Cargo.lock'
        lock.write_text('[[package]]\nname = "ruvent-client"\nsource = "git+https://example.com/ruvent.git?tag=v1#' + 'a' * 40 + '"\n', encoding='utf-8')
        self.assertEqual(deploy.ruvent_revision(source), ('https://example.com/ruvent.git', 'a' * 40))
        manifest.write_text(manifest.read_text(encoding='utf-8').replace('v1', 'v2'), encoding='utf-8')
        with self.assertRaises(RuntimeError):
            deploy.ruvent_revision(source)

    def test_wait_for_idle_leaves_ingress_open(self):
        runtime = Mock()
        runtime.gateway_probe.side_effect = [
            {'backends': [{'active': active, 'queued': queued}]} for active, queued in [(1, 0), (0, 1), (0, 0)]]
        with patch.object(remote.time, 'sleep'), patch.object(remote, 'gate') as gate:
            remote.wait_for_idle(self.root, runtime)
            gate.assert_not_called()
        self.assertEqual(runtime.gateway_probe.call_count, 3)
        self.assertFalse((self.root / 'active.json').exists())

    def test_failed_drain_preserves_healthy_original_processes(self):
        releases = {'worker': 'old', 'server': 'old', 'gateway': 'old'}
        runtime = Mock(state={'processes': {'worker': 1}, 'releases': releases})
        runtime.ready.return_value = True
        with (patch.object(remote, 'ACTIVE', self.root / 'active.json'),
              patch.object(remote, 'runtime', return_value=runtime),
              patch.object(remote, 'stop_services') as stop,
              patch.object(remote, 'start_services') as start,
              patch.object(remote, 'gate') as gate):
            remote.rollback(self.root, {'runId': self.root.name, 'previousReleases': releases})
            stop.assert_not_called()
            start.assert_called_once_with(releases)
            gate.assert_called_once_with(self.root.name, False)
        self.assertEqual(remote.read(self.root / 'status.json')['status'], 'rolled-back')
        self.assertFalse((self.root / 'active.json').exists())

    def test_code_swap_and_rollback_preserve_data(self):
        app = self.root / 'app'
        web = app / 'dashboard/apps/dashboard'
        run = self.root / 'run'
        with patch.multiple(remote, APP=app, WEB=web):
            for relative, live in remote.live_code():
                if relative.startswith('manager/'):
                    live.parent.mkdir(parents=True, exist_ok=True)
                    live.write_text('old', encoding='utf-8')
                    staged = run / 'candidate' / relative
                    staged.parent.mkdir(parents=True, exist_ok=True)
                    staged.write_text('new', encoding='utf-8')
                else:
                    live.mkdir(parents=True)
                    (live / 'entry').write_text('old', encoding='utf-8')
                    staged = run / 'candidate' / relative
                    staged.mkdir(parents=True)
                    (staged / 'entry').write_text('new', encoding='utf-8')
            data = web / 'data/login.sqlite'
            data.parent.mkdir(parents=True)
            data.write_bytes(b'live-account-data')
            remote.replace_code(run)
            self.assertEqual((web / 'dist/entry').read_text(), 'new')
            self.assertEqual(data.read_bytes(), b'live-account-data')
            remote.restore_code(run)
            self.assertEqual((web / 'dist/entry').read_text(), 'old')
            self.assertEqual(data.read_bytes(), b'live-account-data')
            remote.restore_code(run)
            self.assertEqual((app / 'deploy/apibond-live.py').read_text(), 'old')


if __name__ == '__main__':
    unittest.main()
