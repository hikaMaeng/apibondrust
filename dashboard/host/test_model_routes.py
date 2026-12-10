import json
import unittest
from hashlib import sha256
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import Mock

from runtime import Runtime


class ModelRoutesTest(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        live = Path(temp.name)
        self.config = live / "apibond.json"
        self.runtime = Runtime(None, live)
        raw = json.dumps({
            "models": {
                "chat": {"backends": [
                    {"backend": "slow", "model": "remote-2", "priority": 2},
                    {"backend": "primary", "model": "remote-1"},
                    {"backend": "missing", "model": "remote-3", "priority": 3}
                ]},
                "staged-only": {"backends": []}
            },
            "backends": {
                "slow": {"apis": ["openai"], "auth": {"secret": "should-never-leak"}},
                "primary": {"apis": ["openai", "responses"], "base_url": "http://private.example"},
                "missing": {"apis": ["openai"]}
            }
        }).encode()
        self.config.write_bytes(raw)
        self.status = {"config": {"sha256": sha256(raw).hexdigest()}, "models": {"chat": 42}, "backends": [
            {"id": "primary", "active": 1, "queued": 2, "available": True},
            {"id": "slow", "active": 3, "queued": 4, "available": False}
        ]}
        self.runtime.probe = Mock(return_value=({"http": 200}, self.status))

    def test_only_live_aliases_and_safe_binding_fields_are_rendered(self):
        result = self.runtime.routing_status(18180)
        self.assertEqual(result, {"requests": {"active": 4, "queued": 6}, "modelRoutes": {
            "state": "verified", "features": {"auto": None, "decisions": None},
            "models": [{"id": "chat", "apis": ["openai", "responses"], "bindings": [
                {"backend": "primary", "model": "remote-1", "priority": 0, "available": True},
                {"backend": "slow", "model": "remote-2", "priority": 2, "available": False},
                {"backend": "missing", "model": "remote-3", "priority": 3, "available": None}
            ]}]
        }})
        self.runtime.probe.assert_called_once_with("/status", 18180)

    def test_staged_changes_use_only_the_same_verified_fingerprint(self):
        verified = self.runtime.routing_status(18180)
        self.config.write_bytes(b'{"models": {}}')
        self.assertEqual(self.runtime.routing_status(18180), verified)
        self.status["config"]["sha256"] = "f" * 64
        self.assertEqual(self.runtime.routing_status(18180)["modelRoutes"], {
            "state": "unverified", "models": [{"id": "chat", "apis": [], "bindings": None}]
        })

    def test_unreachable_worker_does_not_show_cached_routes_as_live(self):
        self.runtime.routing_status(18180)
        self.runtime.probe.return_value = ({"http": 503}, {})
        self.assertEqual(self.runtime.routing_status(18180), {
            "requests": None, "modelRoutes": {"state": "unavailable", "models": []}
        })

    def test_token_protected_runtime_probes_use_the_local_admin_api(self):
        self.runtime.probe.return_value = ({"http": 401, "ms": 2}, {})
        self.runtime.admin = Mock(side_effect=[(200, {"event_servers_observed": 1}), (200, self.status)])
        health = self.runtime.health(18180)
        self.assertEqual((health["http"], health["observed"]), (200, 1))
        self.assertEqual(self.runtime.routing_status(18180)["modelRoutes"]["state"], "verified")
        self.assertEqual([call.args for call in self.runtime.admin.call_args_list],
                         [("/admin/healthz", 18180), ("/admin/status", 18180)])
