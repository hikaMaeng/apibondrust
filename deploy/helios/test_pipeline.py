import json
from io import BytesIO
import shutil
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

    def ingress_fixture(self, config):
        live = self.root / 'live'
        live.mkdir()
        path = live / 'apibond.json'
        path.write_bytes(json.dumps(config).encode() + b'\r\n')
        backup = self.root / 'backup'
        backup.mkdir()
        shutil.copyfile(path, backup / path.name)
        artifact.write_json(backup / 'manifest.json', artifact.catalog(backup))
        return path

    def test_ingress_migration_and_exact_rollback(self):
        path = self.ingress_fixture({'runtime': {'worker_threads': 8}, 'events': {'servers': ['server']}})
        original = path.read_bytes()
        with (patch.object(remote, 'LIVE', path.parent),
              patch.object(remote, 'portproxy_target', return_value=remote.PORTPROXY_TARGET),
              patch.object(remote, 'set_portproxy') as route):
            remote.migrate_ingress(self.root)
            route.assert_called_once_with(False)
            doc = remote.read(path)
            self.assertEqual(doc['runtime'], {'worker_threads': 8, 'signed_ingress': remote.INGRESS})
            self.assertEqual(remote.INGRESS, {'listen': '192.168.0.128:18181', 'proxy_ip': '192.168.0.19'})
            self.assertFalse((path.parent / '.apibond').exists())
            self.assertEqual(doc['events'], {'servers': ['server'], 'part_memory_bytes': 256 * 1024 * 1024})
            remote.restore_ingress(self.root)
            route.assert_called_with(True)
            self.assertEqual(path.read_bytes(), original)

    def test_ingress_preserves_dell_and_rejects_the_old_proxy(self):
        ingress = {'listen': '192.168.0.128:18181', 'proxy_ip': '192.168.0.19'}
        doc = {'runtime': {'signed_ingress': ingress}, 'events': {'part_memory_bytes': 0}}
        self.assertEqual(remote.ingress_config(doc, None)['runtime']['signed_ingress'], ingress)
        doc['runtime']['signed_ingress'] = {**ingress, 'proxy_ip': '192.168.0.6'}
        with self.assertRaisesRegex(RuntimeError, 'Unexpected proxy'):
            remote.ingress_config(doc, None)

    def test_ingress_does_not_override_operator_memory_or_restore_an_absent_rule(self):
        path = self.ingress_fixture({'events': {'part_memory_bytes': 0}})
        with (patch.object(remote, 'LIVE', path.parent),
              patch.object(remote, 'portproxy_target', return_value=None),
              patch.object(remote, 'set_portproxy') as route):
            remote.migrate_ingress(self.root)
            self.assertEqual(remote.read(path)['events']['part_memory_bytes'], 0)
            remote.restore_ingress(self.root)
            route.assert_called_once_with(False)

    def test_ingress_refuses_unknown_forwarding_and_changed_configuration(self):
        path = self.ingress_fixture({'events': {}})
        with (patch.object(remote, 'LIVE', path.parent),
              patch.object(remote, 'portproxy_target', return_value='127.0.0.1/9999') as target,
              patch.object(remote, 'set_portproxy') as route):
            with self.assertRaisesRegex(RuntimeError, 'Unexpected proxy'):
                remote.migrate_ingress(self.root)
            target.return_value = remote.PORTPROXY_TARGET
            path.write_bytes(b'{"events":{"part_memory_bytes":128}}')
            with self.assertRaisesRegex(RuntimeError, 'changed since backup'):
                remote.migrate_ingress(self.root)
            route.assert_not_called()
            self.assertFalse((self.root / 'prior-ingress.json').exists())

    def test_gf_policy_returns_only_a_boolean_and_tracks_effective_token_count(self):
        live = self.root / 'app/work/live'
        settings = live / '.apibond/tokens.json'
        settings.parent.mkdir(parents=True)
        # Execute the SSH payload on local test files under Windows PowerShell.
        with (patch.object(deploy, 'REMOTE', str(self.root).replace("'", "''")),
              patch.object(deploy, 'ssh', side_effect=remote.powershell)):
            artifact.write_json(live / 'apibond.json', {'inbound_auth': {'mode': 'none'}})
            self.assertFalse(deploy.domain_token_required())
            artifact.write_json(settings, {'enabled': False, 'tokens': {'test-id': {'digest': [0] * 32}}})
            self.assertTrue(deploy.domain_token_required())
            artifact.write_json(settings, {'enabled': True, 'tokens': {}})
            self.assertFalse(deploy.domain_token_required())
            artifact.write_json(live / 'apibond.json', {'inbound_auth': {'mode': 'keys'}})
            self.assertTrue(deploy.domain_token_required())
            settings.write_bytes(b'{"tokens": "private-test-value"')
            with self.assertRaises(RuntimeError) as failed:
                deploy.domain_token_required()
            self.assertNotIn('private-test-value', str(failed.exception))

    def test_backup_accepts_absent_token_storage_and_preserves_existing_settings(self):
        live = self.root / 'live'
        live.mkdir()
        artifact.write_json(live / 'ruvent-server.json', {})
        with patch.multiple(remote, LIVE=live, APP=self.root, WEB=self.root / 'web'):
            remote.backup_data(self.root)
            self.assertFalse((self.root / 'backup/.apibond').exists())
            storage = live / '.apibond'
            storage.mkdir()
            artifact.write_json(storage / 'tokens.json', {'enabled': False, 'tokens': {}})
            run = self.root / 'next'
            run.mkdir()
            remote.backup_data(run)
            self.assertEqual(artifact.catalog(storage), artifact.catalog(run / 'backup/.apibond'))

    @staticmethod
    def dashboard_response(url, timeout):
        if url == deploy.API + '/admin/api/health':
            return BytesIO(b'{"status":"ok"}')
        if url == deploy.API + '/admin/':
            response = BytesIO()
            response.headers = {'Content-Type': 'text/html'}
            return response
        raise AssertionError(url)

    def test_domain_policy_and_direct_lan_have_independent_acceptance_conditions(self):
        ok = Mock(stdout=b'{"data":[{"id":"model"}]}\n200')
        denied = Mock(stdout=b'{"error":{"type":"authentication_error","code":401}}\n401')
        for enabled in (False, True):
            with (self.subTest(enabled=enabled),
                  patch.object(deploy, 'urlopen', side_effect=self.dashboard_response) as admin,
                  patch.object(deploy, 'domain_token_required', return_value=enabled),
                  patch.object(deploy.subprocess, 'run', side_effect=[ok, denied if enabled else ok]) as curl):
                self.assertEqual(deploy.public_check(), {'lanModelsStatus': 200, 'domainTokenRequired': enabled,
                                                        'domainModelsStatus': 401 if enabled else 200})
                self.assertEqual(admin.call_count, 2)
                self.assertEqual([item.args[0][-1] for item in curl.call_args_list],
                                 ['http://192.168.0.128:18180/v1/models', 'https://apibond.neurondev.net/v1/models'])
        for enabled, lan, domain in [(True, ok, ok), (False, ok, denied), (True, denied, denied),
                                     (True, ok, Mock(stdout=b'{"error":{}}\n401')),
                                     (False, ok, Mock(stdout=b'{"data":[]}\n200'))]:
            with (self.subTest(enabled=enabled, lan=lan, domain=domain),
                  patch.object(deploy, 'urlopen', side_effect=self.dashboard_response),
                  patch.object(deploy, 'domain_token_required', return_value=enabled),
                  patch.object(deploy.subprocess, 'run', side_effect=[lan, domain]),
                  self.assertRaises(RuntimeError)):
                deploy.public_check()

    def test_direct_lan_inference_omits_output_limits_and_requires_a_terminal_event(self):
        normal = Mock(stdout=b'{"choices":[{"message":{"content":"OK"},"finish_reason":"stop"}]}')
        fragment = b'data: {"choices":[{"delta":{"content":"OK"},"finish_reason":"stop"}]}\n\n'
        with patch.object(deploy.subprocess, 'run', side_effect=[normal, Mock(stdout=fragment + b'data: [DONE]\n\n')]) as curl:
            deploy.public_smoke()
            self.assertEqual(curl.call_count, 2)
            for streaming, request in zip((False, True), curl.call_args_list):
                self.assertEqual(request.args[0][-1], 'http://192.168.0.128:18180/v1/chat/completions')
                self.assertIn('--noproxy', request.args[0])
                self.assertEqual(json.loads(request.kwargs['input']), {
                    'model': deploy.SMOKE_MODEL, 'messages': [{'role': 'user', 'content': 'Reply only OK.'}],
                    'stream': streaming})
        with (patch.object(deploy.subprocess, 'run', side_effect=[normal, Mock(stdout=fragment)]),
              self.assertRaisesRegex(RuntimeError, 'did not complete')):
            deploy.public_smoke()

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
        metadata.update(toolchain={}, ruventRevision='r')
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

    def staged(self):
        app = self.root / 'app'
        app.mkdir()
        artifact.write_json(app / 'release.json', {'runId': 'previous'})
        run = self.root / self.run_id
        run.mkdir()
        self.sha = artifact.digest(self.fixture().rename(run / 'release.zip'))
        self.releases = dict.fromkeys(('gateway', 'worker', 'server'), 'old')
        self.enterContext(patch.multiple(remote, APP=app, LIVE=app / 'live', WEB=app / 'web',
                                         RUNS=self.root, ACTIVE=self.root / 'active.json'))
        self.enterContext(patch.object(remote, 'runtime', return_value=Mock(state={'releases': self.releases})))
        self.enterContext(patch.object(remote, 'preflight', side_effect=artifact.verify_tree))
        self.register = self.enterContext(patch.object(remote, 'register_tasks'))
        remote.prepare(run, self.sha)
        payload = self.root / 'payload'
        shutil.copytree(payload / 'binaries', remote.LIVE / 'releases/old')
        for relative, live in remote.live_code():
            source = payload / relative
            live.parent.mkdir(parents=True, exist_ok=True)
            (shutil.copy2 if source.is_file() else shutil.copytree)(source, live)
        return run

    def test_prepare_check_and_resume_cannot_activate(self):
        run = self.staged()
        remote.inspect_candidate(run, self.sha)
        with patch.object(deploy, 'ssh', return_value=(run / 'status.json').read_bytes()) as ssh:
            with self.assertRaisesRegex(RuntimeError, 'not been activated'):
                deploy.resume(run.name)
            self.assertEqual(ssh.call_count, 1)
        with self.assertRaisesRegex(RuntimeError, 'not requested'):
            remote.apply(run)
        self.register.assert_not_called()
        self.assertEqual(remote.read(remote.APP / 'release.json'), {'runId': 'previous'})
        self.assertFalse(remote.ACTIVE.exists())

    def test_changed_candidate_or_base_blocks_activation(self):
        run = self.staged()
        with self.assertRaisesRegex(RuntimeError, 'archive changed'):
            remote.inspect_candidate(run, '0' * 64, True)
        (run / 'candidate/web/front/index.html').write_bytes(b'changed')
        with self.assertRaisesRegex(ValueError, 'hashes differ'):
            remote.inspect_candidate(run, self.sha, True)
        artifact.write_json(remote.APP / 'release.json', {'runId': 'another'})
        with self.assertRaisesRegex(RuntimeError, 'Installation changed'):
            remote.inspect_candidate(run, self.sha, True)
        self.register.assert_not_called()

    def test_resume_enforces_domain_policy_and_records_both_paths(self):
        installed = json.dumps({'status': 'success', 'runId': self.run_id})
        models = Mock(stdout=b'{"data":[{"id":"model"}]}\n200')
        denied = Mock(stdout=b'{"error":{"type":"authentication_error"}}\n401')
        receipt = self.root / self.run_id / 'acceptance.json'
        with (patch.object(deploy, 'RUNS', self.root),
              patch.object(deploy, 'ssh', side_effect=[installed, 'True', installed, 'True']),
              patch.object(deploy, 'urlopen', side_effect=self.dashboard_response),
              patch.object(deploy.subprocess, 'run', side_effect=[models, models, models, denied]),
              patch.object(deploy, 'public_smoke') as smoke,
              patch.object(deploy, 'public_browser') as browser):
            with self.assertRaisesRegex(RuntimeError, 'HTTP 200'):
                deploy.resume(self.run_id)
            self.assertEqual(deploy.read_json(receipt)['status'], 'failed')
            smoke.assert_not_called()
            browser.assert_not_called()
            deploy.resume(self.run_id)
            smoke.assert_called_once_with()
            browser.assert_called_once_with(receipt.parent)
            result = deploy.read_json(receipt)
            self.assertEqual(result['status'], 'passed')
            self.assertEqual(result['inferenceBase'], deploy.LAN_API)
            self.assertTrue(result['domainTokenRequired'])
            self.assertEqual((result['lanModelsStatus'], result['domainModelsStatus']), (200, 401))

    def test_identical_release_preserves_all_processes(self):
        run = self.staged()
        remote.inspect_candidate(run, self.sha, True)
        self.register.assert_not_called()
        status = remote.read(run / 'status.json')
        self.assertEqual((status['status'], status['mode'], status['release']), ('success', 'unchanged', self.releases))
        with self.assertRaisesRegex(RuntimeError, 'not prepared'):
            remote.inspect_candidate(run, self.sha, True)

    def test_server_native_and_rehearsal_require_full_activation(self):
        run = self.staged()
        manifest = remote.read(run / 'release.json')
        self.assertEqual(remote.deployment_mode({**manifest, 'kind': 'rehearsal'}, self.releases), 'full')
        for path in [remote.WEB / 'dist/server/index.js', remote.APP / 'dashboard/host/runtime.py',
                     remote.APP / 'deploy/apibond-live.py', remote.LIVE / 'releases/old/ruvent-server.exe']:
            with self.subTest(path=path):
                original = path.read_bytes()
                path.write_bytes(b'old')
                self.assertEqual(remote.deployment_mode(manifest, self.releases), 'full')
                path.write_bytes(original)

    def front_update(self, failure=False):
        run = self.staged()
        index = remote.WEB / 'dist/front/index.html'
        index.write_bytes(b'old')
        remote.inspect_candidate(run, self.sha, True)
        self.register.assert_called_once_with(run)
        self.assertEqual(remote.read(run / 'status.json')['mode'], 'front')
        with (patch.object(remote, 'stop_services') as stop, patch.object(remote, 'gate') as gate,
              patch.object(remote, 'stop_web') as stop_web, patch.object(remote, 'start_dashboard') as start):
            if failure:
                start.side_effect = [RuntimeError('health'), None]
                with self.assertRaisesRegex(RuntimeError, 'health'):
                    remote.apply(run)
                self.assertEqual(index.read_bytes(), b'old')
                self.assertEqual(remote.read(run / 'status.json')['status'], 'rolled-back')
                self.assertEqual(remote.read(remote.APP / 'release.json'), {'runId': 'previous'})
            else:
                remote.apply(run)
                stop_web.assert_called_once_with(remote.TASKS[2], 18182, remote.NODE, 'dist/server/index.js')
                start.assert_called_once_with(self.releases)
                self.assertEqual(index.read_bytes(), b'web/front/index.html')
                self.assertEqual((run / 'previous/web/front/index.html').read_bytes(), b'old')
                self.assertEqual(remote.read(run / 'status.json')['release'], self.releases)
            stop.assert_not_called()
            gate.assert_not_called()
        self.assertFalse(remote.ACTIVE.exists())

    def test_front_activation(self):
        self.front_update()

    def test_front_rollback(self):
        self.front_update(failure=True)

    def test_missing_stale_or_unpublished_candidate_stops_before_activation(self):
        saved = self.root / 'candidate.json'
        with patch.object(deploy, 'CANDIDATE', saved), patch.object(deploy, 'worker') as worker:
            with self.assertRaisesRegex(RuntimeError, 'No candidate'):
                deploy.candidate('a' * 40, True)
            artifact.write_json(saved, {'runId': self.run_id, 'revision': 'b' * 40})
            with self.assertRaisesRegex(RuntimeError, 'does not match'):
                deploy.candidate('a' * 40, True)
            with patch.object(deploy, 'upstream_head', return_value='b' * 40):
                with self.assertRaisesRegex(RuntimeError, 'published main'):
                    deploy.ensure_current('a' * 40)
            worker.assert_not_called()

    def test_native_reuse_requires_matching_inputs_and_accepted_hashes(self):
        run = self.staged()
        shutil.copytree(self.root / 'payload', run / 'payload')
        status = {'runId': self.run_id, 'revision': 'a' * 40}
        artifact.write_json(run / 'acceptance.json', dict(status, status='passed'))
        artifact.write_json(run / 'result.json', dict(status, status='success'))
        artifact.write_json(run / 'artifact.json', dict(status, sha256=self.sha))
        metadata = dict(status, toolchain={}, ruventRevision='r', nativeRecipe=1)
        with (patch.object(deploy, 'RUNS', self.root), patch.dict(deploy.os.environ, {}, clear=True),
              patch.object(deploy, 'native_inputs', return_value=['same']) as inputs):
            self.assertTrue(deploy.prior_binaries(metadata))
            inputs.side_effect = [['before'], ['after']]
            self.assertIsNone(deploy.prior_binaries(metadata))
            inputs.side_effect = None
            (run / 'payload/binaries/ruvent-server.exe').write_bytes(b'changed')
            self.assertIsNone(deploy.prior_binaries(metadata))

    def test_gf_destination_and_task_identity(self):
        self.assertEqual(Path(deploy.REMOTE), remote.ROOT)
        self.assertEqual(remote.ROOT.as_posix(), 'C:/Users/Public/Desktop/APIBond')
        self.assertEqual(deploy.REMOTE_SCP, remote.ROOT.as_posix())
        for name in ('Recover-Deployment.ps1', 'Status.ps1', 'Switch-DirectBackends.py'):
            with self.subTest(script=name):
                self.assertIn(deploy.REMOTE, (deploy.HERE / name).read_text(encoding='utf-8-sig'))
        self.assertTrue(all(task.startswith('APIBond-GF-') for task in remote.TASKS))
        self.assertEqual(deploy.CANDIDATE.name, 'gf-candidate.json')
        with patch.object(deploy, 'call', return_value=Mock(stdout='ok')) as call:
            deploy.ssh('hostname')
            self.assertIn('gf', call.call_args.args[0])
            self.assertNotIn('helios', call.call_args.args[0])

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
        idle = {'backends': [{'active': 0, 'queued': 0}]}
        runtime.gateway_probe.side_effect = [
            {'backends': [{'active': 1, 'queued': 0}]}, {'backends': [{'active': 0, 'queued': 1}]},
            idle, {'active_requests': 1}, idle, {}]
        with patch.object(remote.time, 'sleep'), patch.object(remote, 'gate') as gate:
            remote.wait_for_idle(self.root, runtime)
            gate.assert_not_called()
        self.assertEqual(runtime.gateway_probe.call_count, 6)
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
