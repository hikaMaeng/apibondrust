import importlib.util
import json
from pathlib import Path
import unittest
from unittest.mock import patch


spec = importlib.util.spec_from_file_location("web_check", Path(__file__).with_name("check.py"))
check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check)
config = dict(web=12345, bridge=12346, context="local", docker="docker", base="D:/dashboard")
cid = "a" * 64


def inspect(status="running", health="unhealthy", code=0, project="apibond"):
    labels = {"com.docker.compose.project": project, "com.docker.compose.service": "dashboard",
              "com.docker.compose.project.working_dir": config["base"]}
    ports = {"18080/tcp": [{"HostIp": "127.0.0.1", "HostPort": str(config["web"])}]}
    return " ".join(map(json.dumps, [cid, labels, status, health, code, ports]))


class SupervisorTest(unittest.TestCase):
    @patch.object(check, "healthy", return_value=False)
    @patch.object(check, "run")
    def test_container_scope(self, run, _):
        for sample in [inspect(health="healthy"), inspect(project="other"), inspect("exited"),
                       inspect("paused"), inspect("exited", code=143)]:
            run.reset_mock()
            run.return_value = sample
            check.repair_web(config)
            self.assertEqual(run.call_count, 1)
        for sample, expected in [(inspect(), "restart"), (inspect("exited", code=1), "start")]:
            run.return_value = sample
            self.assertEqual(check.repair_web(config), expected)
            self.assertEqual(run.call_args.args[0][-1], cid)

    @patch.object(check, "repair_bridge")
    @patch.object(check, "repair_web")
    def test_debounce_and_limit(self, web, bridge):
        state = {}
        with patch.object(check, "healthy", side_effect=lambda port, is_bridge: is_bridge):
            for i in range(12):
                check.tick(config, state, i * 60, lambda *_: None)
                self.assertEqual(web.call_count, min((i+1)//3, 2))
            bridge.assert_not_called()
        with patch.object(check, "healthy", return_value=True):
            check.tick(config, state, 800, lambda *_: None)
            self.assertEqual(state["web"]["failures"], 0)
        with patch.object(check, "healthy", side_effect=lambda port, is_bridge: not is_bridge):
            for i in range(3):
                check.tick(config, state, 900+i*60, lambda *_: None)
            bridge.assert_called_once()
            self.assertEqual(web.call_count, 2)


if __name__ == "__main__":
    unittest.main()
