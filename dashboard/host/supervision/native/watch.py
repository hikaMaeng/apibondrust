"""Dashboard host: wait for one native process without polling its API."""

import ctypes
from ctypes import wintypes as wt
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import time


kernel = ctypes.WinDLL("kernel32", use_last_error=True)


def volume(path):
    directory = str(Path(path).resolve(strict=True))
    mount = ctypes.create_unicode_buffer(32768)
    name = ctypes.create_unicode_buffer(128)
    if not kernel.GetVolumePathNameW(directory, mount, len(mount)):
        raise ctypes.WinError(ctypes.get_last_error())
    if not kernel.GetVolumeNameForVolumeMountPointW(mount.value, name, len(name)):
        raise ctypes.WinError(ctypes.get_last_error())
    return name.value


def record(home, event, **data):
    with (home / "events.jsonl").open("a", encoding="utf-8") as out:
        print(json.dumps(dict(time=datetime.now(timezone.utc).isoformat(), event=event, **data)), file=out, flush=True)
        os.fsync(out.fileno())


def digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def watch(handle, ticket):
    home = ticket.parent
    job = json.loads(ticket.read_text(encoding="utf-8"))
    details = {"component": job["component"], "pid": job["pid"], "created": job["created"]}
    process = wt.HANDLE(handle)
    if kernel.GetProcessId(process) != job["pid"]:
        raise RuntimeError("invalid inherited process handle")
    record(home, "armed", monitor=os.getpid(), **details)
    ticket.with_suffix(".ready").touch(exist_ok=False)
    if kernel.WaitForSingleObject(process, wt.DWORD(0xffffffff)) != 0:
        raise ctypes.WinError(ctypes.get_last_error())
    code = wt.DWORD()
    if not kernel.GetExitCodeProcess(process, ctypes.byref(code)):
        raise ctypes.WinError(ctypes.get_last_error())
    kernel.CloseHandle(process)
    record(home, "exit", code=code.value, stderr=job["stderr"], **details)
    if code.value == 0:
        return
    manager = Path(job["manager"])
    live = Path(job["live"])
    # Retry availability only. A rejected journal, changed installation or a
    # failed start is never retried by this generation.
    for delay in (1, 2, 4, 8, 15, 30, 60, 120):
        time.sleep(delay)
        try:
            if volume(live) != job["live_volume"] or (job["component"] == "server" and volume(job["journal"]) != job["journal_volume"]):
                record(home, "blocked", reason="volume mismatch", **details)
                return
            if any(digest(manager.with_name(name)) != sha for name, sha in job["scripts"].items()):
                record(home, "blocked", reason="manager changed", **details)
                return
            result = subprocess.run(
                [sys.executable, "-B", "-X", "utf8", manager, "--live-dir", live,
                 "recover", "--component", job["component"], "--generation", str(job["created"])],
                stdin=subprocess.DEVNULL, creationflags=subprocess.CREATE_NO_WINDOW, timeout=150,
            )
            if result.returncode != 75:
                record(home, "recovery_result", code=result.returncode, **details)
                return
        except OSError as error:
            record(home, "waiting", error=str(error), **details)
        except subprocess.TimeoutExpired:
            record(home, "blocked", reason="manager timeout", **details)
            return
    record(home, "blocked", reason="availability timeout", **details)


if __name__ == "__main__":
    watch(int(sys.argv[1]), Path(sys.argv[2]))
