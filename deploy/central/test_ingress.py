"""No live keys, services or network access required."""

import asyncio
import importlib.util
from pathlib import Path
import tempfile
import time
from types import SimpleNamespace
from unittest import IsolatedAsyncioTestCase, main, mock

spec = importlib.util.spec_from_file_location("ingress", Path(__file__).resolve().parents[1] / "https-ingress.py")
ingress = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ingress)


class NativeRoute(IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.lease = Path(temp.name) / "ready"
        self.switch = Path(temp.name) / "switch"
        self.enterContext(mock.patch.object(ingress, "READY", self.lease))
        self.enterContext(mock.patch.object(ingress, "ENABLED", self.switch))
        self.connect = self.enterContext(mock.patch.object(asyncio, "open_connection"))
        self.args = SimpleNamespace(bond=18444, other=18443)

    async def test_switch_lease_drift_and_other_domains(self):
        async def route(bond, port):
            self.connect.reset_mock()
            await ingress.connect_upstream(self.args, bond)
            self.connect.assert_awaited_once_with("127.0.0.1", port)

        await route(True, 18444)
        self.switch.write_bytes(b"on")
        await route(True, 18444)
        self.lease.touch()
        await route(True, 18445)
        await route(False, 18443)
        with mock.patch.object(time, "time", return_value=self.lease.stat().st_mtime + 46):
            await route(True, 18444)
        self.switch.write_bytes(b"off")
        await route(True, 18444)

    async def test_probe_failure_and_fallback(self):
        self.args.native = 28445
        for failure in (ConnectionRefusedError(), TimeoutError()):
            self.connect.reset_mock()
            self.connect.side_effect = [failure, ("read", "write")]
            self.assertEqual(await ingress.connect_upstream(self.args, True), ("read", "write"))
            self.assertEqual(self.connect.await_args_list, [mock.call("127.0.0.1", 28445), mock.call("127.0.0.1", 18444)])

    async def test_no_replay_after_write(self):
        self.args.native = 28445
        client = mock.Mock()
        client.get_extra_info.return_value = ("192.0.2.3", 443)
        upstream = mock.Mock()
        upstream.drain = mock.AsyncMock(side_effect=ConnectionResetError())
        self.connect.return_value = (None, upstream)
        with mock.patch.object(ingress, "inspect_hello", return_value=(True, b"hello")):
            await ingress.relay(None, client, b"dummy", self.args)
        self.connect.assert_awaited_once_with("127.0.0.1", 28445)
        self.assertEqual(upstream.write.call_count, 2)
        upstream.close.assert_called_once()


if __name__ == "__main__":
    main()
