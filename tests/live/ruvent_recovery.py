"""Windows integration check, only on disposable loopback processes and two scratch volumes."""

import argparse
import ctypes
from ctypes import wintypes as wt
import json
import os
from pathlib import Path
import runpy
import secrets
import shutil
import socket
import tempfile
import time
from urllib.error import HTTPError


ROOT = Path(__file__).resolve().parents[2]
manager = runpy.run_path(str(ROOT / "deploy/apibond-live.py"))
import ruvent_recovery as guard


def port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def write(path, value):
    path.write_text(json.dumps(value), encoding="utf-8")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("release", type=Path)
    ap.add_argument("scratch", type=Path)
    args = ap.parse_args()
    with tempfile.TemporaryDirectory(dir=args.scratch) as folder, tempfile.TemporaryDirectory(dir=os.environ["LOCALAPPDATA"]) as logs:
        live = Path(folder).resolve()
        home = Path(logs).resolve()
        release = live / "releases/test"
        shutil.copytree(args.release, release)
        app = manager["read_json"](ROOT / "apibond.example.json")
        server = manager["read_json"](ROOT / "deploy/ruvent-server.example.json")
        journal = live / "journal"
        server.update(listen=f"127.0.0.1:{port()}", journal=str(journal))
        token = secrets.token_hex(32)
        server["credentials"][0]["token"] = token
        app["listen"] = f"127.0.0.1:{port()}"
        app["events"].update(servers=[server["listen"]], token_env="APIBOND_EVENTS_TOKEN", parts_dir=str(live / "parts"))
        app["backends"] = {"a": {"base_url": f"http://127.0.0.1:{port()}/v1", "apis": ["openai"], "capacity": 1, "auth": {"scheme": "none"}}}
        app["models"] = {"test": {"backends": [{"backend": "a", "model": "actual"}]}}
        app["routing"] = {}
        write(live / "apibond.json", app)
        write(live / "ruvent-server.json", server)
        (live / "token").write_text(token, encoding="utf-8")
        runtime = lambda: manager["Runtime"](live)
        r = runtime()
        try:
            r.start(r.targets(("server",), "test"))
            r.stop(("server",))
            guard.protect(r, home)
            saved_path = r.state["protection"]["journal"]
            r.state["protection"]["journal"] = saved_path.swapcase()
            guard.validate_location(r)
            r.state["protection"]["journal"] = saved_path
            print("PASS Windows path case with matching volume and journal identity")
            r.start(r.targets(manager["COMPONENTS"], "test"))
            before = r.state["processes"].copy()
            failed = before["server"]
            assert Path(failed["exe"]).parent == release and r.ready()
            def crash(component):
                proc = r.component(component)
                if not proc or Path(proc["exe"]).parent != release:
                    raise RuntimeError("not a fixture process")
                kill = manager["open_process"](0x101001, False, proc["pid"])
                try:
                    if not kill or manager["identity"](kill, proc["pid"]) != proc:
                        raise RuntimeError("fixture identity changed")
                    if not ctypes.windll.kernel32.TerminateProcess(wt.HANDLE(kill), 17):
                        raise RuntimeError("fixture termination failed")
                finally:
                    manager["close_handle"](kill)
            crash("server")
            def unavailable():
                try:
                    r.get("/healthz")
                except HTTPError as e:
                    return e.code == 503 and json.load(e)["event_servers_observed"] == 0
                return False
            manager["eventually"](unavailable, 5, "missing 503")
            manager["eventually"](lambda: runtime().ready(), 35, "did not recover")
            r = runtime()
            assert r.component("server")["pid"] != failed["pid"]
            assert all(r.component(key) == before[key] for key in ("gateway", "worker"))
            assert r.get("/healthz")["status"] == "ok"
            print("PASS 503 -> 200, Ruvent replaced, worker and gateway unchanged")
            manager["eventually"](lambda: '"restored"' in (home / "events.jsonl").read_text(encoding="utf-8"), 8, "missing restoration event")
            for index, component in enumerate(("worker", "gateway"), 2):
                r = runtime()
                old = r.state["processes"].copy()
                crash(component)
                manager["eventually"](lambda: (home / "events.jsonl").read_text(encoding="utf-8").count('"restored"') >= index,
                                      35, "no restoration for " + component)
                r = runtime()
                assert r.ready() and r.component(component) != old[component]
                assert all(r.component(n) == old[n] for n in old if n != component)
                print("PASS recovered only", component)
            r.stop(manager["COMPONENTS"])
            time.sleep(2)
            assert not runtime().state["processes"] and not manager["listeners"](r.ports["server"])
            print("PASS planned stop")
            def blocked(reason):
                try:
                    guard.preflight(r, release / "ruvent-server.exe", False)
                except (RuntimeError, OSError) as error:
                    print("PASS blocked", reason, str(error)[:90])
                    return
                raise AssertionError(reason)
            valid = r.state["protection"].copy()
            r.state["protection"]["journal_volume"] = "other"
            blocked("wrong disk")
            r.state["protection"] = valid
            marker = journal / ".apibond-id"
            marker.write_text("other", encoding="ascii")
            blocked("wrong journal")
            marker.write_text(valid["id"], encoding="ascii")
            with manager["locked"](journal / "lock"):
                blocked("lock held")
            checkpoint = journal / "checkpoint.ckpt"
            original = checkpoint.read_bytes()
            checkpoint.write_bytes(original[:-1])
            blocked("damaged checkpoint")
            checkpoint.write_bytes(original)
            last = max(journal.glob("*.seg"))
            original = last.read_bytes()
            last.write_bytes(original + b"\x01\x02")
            blocked("torn tail")
            assert last.read_bytes() == original + b"\x01\x02"
            last.write_bytes(original)
            r.state.update(monitors={"server":{"created": failed["created"]}}, recoveries={"server":[time.time()] * 2})
            r.state["processes"]["server"] = failed
            try:
                guard.recover(r, "server", failed["created"], manager["eventually"])
                raise AssertionError("rate limit")
            except RuntimeError as error:
                assert "limit" in str(error)
                print("PASS restart limit")
        finally:
            if (home / "events.jsonl").exists():
                print((home / "events.jsonl").read_text(encoding="utf-8"))
            for f in [*home.glob("watch.log"), *live.glob("runtime-logs/*stderr.log")]:
                if f.stat().st_size:
                    print(f.name, f.read_text(encoding="utf-8")[-600:])
            runtime().stop(manager["COMPONENTS"], skip_drain=True)
            time.sleep(.5)


if __name__ == "__main__":
    main()
