"""Cold start checks and coordination with the dashboard's Windows supervisor."""

import ctypes
import json
import shutil
import subprocess
from pathlib import Path
import sys
import time

from supervision.native.watch import digest, record, volume


def protect(runtime, home, *, allow_same_volume=False):
    """Enroll a stopped installation for supervised restarts."""
    if runtime.state.get("protection") or runtime.state["processes"]:
        raise RuntimeError("protection requires a stopped, unprotected installation")
    policy = {}
    for key, path in (("live", runtime.live), ("home", home)):
        policy[key] = str(path.resolve(strict=True))
        policy[key + "_volume"] = volume(path)
    if not allow_same_volume and policy["live_volume"] == policy["home_volume"]:
        raise RuntimeError("recovery logs must be on a different volume")
    runtime.state["protection"] = policy
    runtime.save()
    (runtime.live / "protection.required").touch(exist_ok=False)


def validate_location(runtime):
    policy = runtime.state["protection"]
    home = Path(policy["home"])
    for key, path in (("live", runtime.live), ("home", home)):
        if not path.is_absolute() or path.resolve(strict=True) != path or path != Path(policy[key]):
            raise RuntimeError(f"unexpected {key} path")
        if volume(path) != policy[key + "_volume"]:
            raise RuntimeError(f"wrong {key} volume")
    return home


def arm(runtime, name, child, stderr):
    home = validate_location(runtime)
    manager = runtime.manager
    scripts = {p.name: digest(p) for p in (manager, Path(__file__))}
    source = manager.parents[1] / "dashboard/host/supervision/native/watch.py"
    watcher = home / ("watch-" + digest(source)[:16] + ".py")
    if not watcher.exists():
        shutil.copyfile(source, watcher)
    if digest(watcher) != digest(source):
        raise RuntimeError("supervisor image changed")
    job = dict(runtime.state["protection"], **runtime.state["processes"][name], component=name,
               stderr=str(stderr), manager=str(manager), scripts=scripts)
    ticket = home / f"{name}-{job['created']}.json"
    ticket.write_text(json.dumps(job), encoding="utf-8")
    # Pass a real process handle to avoid PID reuse and attach races.
    open_process = ctypes.WinDLL("kernel32", use_last_error=True).OpenProcess
    open_process.restype = ctypes.c_void_p
    handle = open_process(0x101000, True, child.pid)
    if not handle:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        info = subprocess.STARTUPINFO()
        info.lpAttributeList = {"handle_list": [handle]}
        with (home / "watch.log").open("ab") as log:
            watcher_process = subprocess.Popen([sys.executable, "-I", "-B", "-X", "utf8", watcher, str(handle), ticket],
                                               cwd=home, startupinfo=info, close_fds=True,
                                               creationflags=subprocess.CREATE_NO_WINDOW,
                                               stdin=subprocess.DEVNULL, stdout=log, stderr=log)
    finally:
        ctypes.windll.kernel32.CloseHandle(ctypes.c_void_p(handle))
    deadline = time.monotonic() + 8
    while watcher_process.poll() is None and time.monotonic() < deadline:
        if ticket.with_suffix(".ready").is_file():
            runtime.state.setdefault("monitors", {})[name] = {"pid": watcher_process.pid, "created": job["created"]}
            runtime.save()
            return
        time.sleep(.04)
    raise RuntimeError(f"{name} supervisor failed to arm; see watch.log")


def recover(runtime, name, generation, eventually):
    current = runtime.state["processes"].get(name)
    if not current or current["created"] != generation or runtime.component(name):
        return
    if not runtime.state.get("protection") or runtime.state.get("monitors", {}).get(name, {}).get("created") != generation:
        raise RuntimeError("unmanaged recovery request")
    home = validate_location(runtime)
    if name != "server" and not runtime.has_listener("server"):
        raise SystemExit(75)
    now = time.time()
    history = runtime.state.setdefault("recoveries", {})
    attempts = [t for t in history.get(name, []) if now - t < 900]
    if len(attempts) >= 2:
        record(home, "blocked", component=name, reason="two attempts in 15 minutes", created=generation)
        raise RuntimeError("automatic recovery limit reached")
    targets = runtime.targets((name,), None)
    if Path(current["exe"]) != targets[0][2]:
        raise RuntimeError("release changed after failure")
    history[name] = attempts + [now]
    runtime.save()
    record(home, "restarting", component=name, created=generation)
    runtime.start(targets, automatic=True)
    if runtime.component("gateway") and runtime.component("worker"):
        eventually(runtime.ready, 35, "apps did not reconnect to Ruvent")
    record(home, "restored", component=name, pid=runtime.state["processes"][name]["pid"])
