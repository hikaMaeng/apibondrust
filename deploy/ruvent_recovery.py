"""Cold start checks and coordination with the dashboard's Windows supervisor."""

import ctypes
import json
import msvcrt
import os
from pathlib import Path
import secrets
import shutil
import struct
import subprocess
import sys
import tempfile
import time
import zlib

from supervision.native.watch import digest, record, volume


def protect(runtime, home):
    """Enroll an existing stopped journal with a valid checkpoint."""
    if runtime.state.get("protection") or runtime.state["processes"]:
        raise RuntimeError("protection requires a stopped, unprotected installation")
    journal = Path(runtime.events["journal"])
    if not journal.is_absolute() or journal.resolve(strict=True) != journal or not (journal / "checkpoint.ckpt").is_file():
        raise RuntimeError("expected an absolute path to the migrated journal")
    if volume(home) == volume(journal):
        raise RuntimeError("recovery logs must be on a different volume")
    policy = {"id": secrets.token_hex(24)}
    for key, path in (("live", runtime.live), ("journal", journal), ("home", home)):
        policy[key] = str(path.resolve(strict=True))
        policy[key + "_volume"] = volume(path)
    with (journal / ".apibond-id").open("x", encoding="ascii") as marker:
        marker.write(policy["id"])
    runtime.state["protection"] = policy
    runtime.save()
    (runtime.live / "protection.required").touch(exist_ok=False)


def validate_location(runtime, server=True):
    policy = runtime.state["protection"]
    journal = Path(runtime.events["journal"])
    home = Path(policy["home"])
    locations = [("live", runtime.live), ("home", home)]
    if server:
        locations.append(("journal", journal))
    for key, path in locations:
        if not path.is_absolute() or path.resolve(strict=True) != path or path != Path(policy[key]):
            raise RuntimeError(f"unexpected {key} path")
        if volume(path) != policy[key + "_volume"]:
            raise RuntimeError(f"wrong {key} volume")
    if not server:
        return journal, home
    if (journal / ".apibond-id").read_text(encoding="ascii") != policy["id"]:
        raise RuntimeError("journal identity mismatch")
    if not (journal / "checkpoint.ckpt").is_file() or not (journal / "lock").is_file():
        raise RuntimeError("existing checkpoint and journal lock required")
    return journal, home


def listen_pid(pid):
    data = subprocess.check_output(["netstat.exe", "-ano", "-p", "tcp"], creationflags=subprocess.CREATE_NO_WINDOW,
                                   encoding="ascii", errors="replace", timeout=8)
    return any(len(parts := line.split()) == 5 and parts[1].startswith("127.0.0.1:")
               and parts[3:] == ["LISTENING", str(pid)] for line in data.splitlines())


def check_frames(path):
    # Ruvent format 7. Check before launching the probe: it can reclaim
    # obsolete segments immediately after replay, or trim a torn final frame.
    with path.open("rb") as source:
        header = source.read(20)
        if (len(header) != 20 or header[:7] != b"rvseg\0\x07" or header[7] not in (1, 2, 3)
                or struct.unpack_from("<I", header, 8)[0] != int(path.stem)):
            raise RuntimeError("invalid segment header")
        while frame := source.read(8):
            if len(frame) != 8:
                raise RuntimeError("truncated frame header")
            remaining, expected = struct.unpack("<II", frame)
            crc = 0
            while remaining:
                block = source.read(min(remaining, 1024 * 1024))
                if not block:
                    raise RuntimeError("truncated frame")
                remaining -= len(block)
                crc = zlib.crc32(block, crc)
            if expected != crc:
                raise RuntimeError("segment CRC mismatch")


def verify_clone(exe, snapshot, home):
    # Only this disposable copy may be trimmed by the native format reader.
    with tempfile.TemporaryDirectory(prefix="replay-", dir=home) as tmp:
        clone = Path(tmp) / "journal"
        shutil.copytree(snapshot, clone)
        for segment in clone.glob("*.seg"):
            check_frames(segment)
        config = Path(tmp) / "probe.json"
        config.write_text(json.dumps({"listen": "127.0.0.1:0", "journal": str(clone), "durability": "scheduled",
                                      "credentials": [{"name": "probe", "token": secrets.token_hex(32),
                                                       "methods": ["subscribe"]}]}), encoding="utf-8")
        with (home / "replay.log").open("ab") as log:
            child = subprocess.Popen([exe, config], cwd=tmp, stdin=subprocess.DEVNULL, stdout=log, stderr=log,
                                     creationflags=subprocess.CREATE_NO_WINDOW)
            try:
                deadline = time.monotonic() + 40
                while child.poll() is None and time.monotonic() < deadline:
                    if listen_pid(child.pid) and child.poll() is None:
                        return
                    time.sleep(.15)
                raise RuntimeError("isolated Ruvent replay failed; see replay.log")
            finally:
                if child.poll() is None:
                    child.terminate()
                child.wait(timeout=10)


def preflight(runtime, exe, automatic):
    journal, home = validate_location(runtime)
    # A probe is written only during a start, never for a request.
    with tempfile.NamedTemporaryFile(dir=journal) as probe:
        probe.write(os.urandom(32))
        probe.flush()
        os.fsync(probe.fileno())
    with (journal / "lock").open("r+b") as lock:
        msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
        try:
            for p in journal.iterdir():
                if not p.is_file() or p.is_symlink() or p.resolve() != p:
                    raise RuntimeError("unexpected entry in the journal")
            # Preserve the pre-open state outside the journal disk on a failure.
            with tempfile.TemporaryDirectory(dir=home) as temp:
                dest = home / ("incident-" + str(runtime.state["processes"]["server"]["created"])) if automatic else Path(temp) / "snapshot"
                shutil.copytree(journal, dest, ignore=shutil.ignore_patterns("lock"))
                if any(digest(f) != digest(journal / f.name) for f in dest.iterdir()):
                    raise RuntimeError("journal changed during snapshot")
                verify_clone(exe, dest, home)
                validate_location(runtime)
        finally:
            lock.seek(0)
            msvcrt.locking(lock.fileno(), msvcrt.LK_UNLCK, 1)


def arm(runtime, name, child, stderr):
    _, home = validate_location(runtime, name == "server")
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
    _, home = validate_location(runtime, name == "server")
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
