"""Manage the project-owned Windows event server, worker and gateway."""

from argparse import ArgumentParser
from contextlib import contextmanager
import ctypes as win
from ctypes import wintypes as wt
from hashlib import file_digest, sha256
import json
import msvcrt
import os
from pathlib import Path
import subprocess
import sys
import time
import urllib.request
from urllib.error import HTTPError
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "dashboard/host"))
sys.path.insert(0, str(ROOT / "deploy"))
COMPONENTS = ("server", "worker", "gateway")
TARGETS = {"all": COMPONENTS, "server": COMPONENTS[:1], "apps": COMPONENTS[1:], "gateway": ("gateway",), "worker": ("worker",)}
EXECUTABLES = {"server": "ruvent-server.exe", "worker": "apibond-worker.exe", "gateway": "apibond-gateway.exe"}


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *_args, **_kwargs):
        return None


HTTP = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())
WAIT_TIMEOUT = 258


def bind(lib, name, result, *args):
    fn = getattr(lib, name)
    fn.restype, fn.argtypes = result, args
    return fn


kernel = win.WinDLL("kernel32", use_last_error=True)
open_process = bind(kernel, "OpenProcess", wt.HANDLE, wt.DWORD, wt.BOOL, wt.DWORD)
close_handle = bind(kernel, "CloseHandle", wt.BOOL, wt.HANDLE)
wait = bind(kernel, "WaitForSingleObject", wt.DWORD, wt.HANDLE, wt.DWORD)
image_name = bind(kernel, "QueryFullProcessImageNameW", wt.BOOL, wt.HANDLE, wt.DWORD, wt.LPWSTR, win.POINTER(wt.DWORD))
ft = win.POINTER(wt.FILETIME)
process_times = bind(kernel, "GetProcessTimes", wt.BOOL, wt.HANDLE, ft, ft, ft, ft)
attach_console = bind(kernel, "AttachConsole", wt.BOOL, wt.DWORD)
free_console = bind(kernel, "FreeConsole", wt.BOOL)
console_processes = bind(kernel, "GetConsoleProcessList", wt.DWORD, win.POINTER(wt.DWORD), wt.DWORD)
ignore_ctrl_c = bind(kernel, "SetConsoleCtrlHandler", wt.BOOL, win.c_void_p, wt.BOOL)
send_ctrl_c = bind(kernel, "GenerateConsoleCtrlEvent", wt.BOOL, wt.DWORD, wt.DWORD)
local_free = bind(kernel, "LocalFree", win.c_void_p, win.c_void_p)


class Blob(win.Structure):
    _fields_ = (("size", wt.DWORD), ("data", win.POINTER(win.c_ubyte)))


crypt = win.WinDLL("crypt32", use_last_error=True)
blob_ptr = win.POINTER(Blob)
dpapi_args = (blob_ptr, win.c_void_p, win.c_void_p, win.c_void_p, win.c_void_p, wt.DWORD, blob_ptr)
protect_data = bind(crypt, "CryptProtectData", wt.BOOL, *dpapi_args)
unprotect_data = bind(crypt, "CryptUnprotectData", wt.BOOL, *dpapi_args)


def dpapi(value, operation):
    storage = win.create_string_buffer(value)
    source = Blob(len(value), win.cast(storage, win.POINTER(win.c_ubyte)))
    target = Blob()
    if not operation(win.byref(source), None, None, None, None, 1, win.byref(target)):
        raise win.WinError(win.get_last_error())
    try:
        return win.string_at(target.data, target.size)
    finally:
        local_free(target.data)


def read_json(path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


def replace_file(path, value):
    temporary = path.with_name(f".{path.name}.{uuid4().hex}")
    with temporary.open("xb") as stream:
        stream.write(value)
        stream.flush()
        os.fsync(stream.fileno())
    temporary.replace(path)


@contextmanager
def locked(path):
    with path.open("a+b") as f:
        if f.tell() == 0:
            f.write(b"\0")
            f.flush()
        f.seek(0)
        try:
            msvcrt.locking(f.fileno(), msvcrt.LK_NBLCK, 1)
        except OSError:
            if "recover" in sys.argv:
                raise SystemExit(75)
            raise
        try:
            yield
        finally:
            f.seek(0)
            msvcrt.locking(f.fileno(), msvcrt.LK_UNLCK, 1)


@contextmanager
def process_handle(pid):
    handle = open_process(0x101000, False, pid)
    if not handle and win.get_last_error() != 87:
        raise win.WinError(win.get_last_error())
    try:
        yield handle
    finally:
        if handle:
            close_handle(handle)


def identity(handle, pid):
    if not handle:
        return None
    code = wait(handle, 0)
    if code == 0:
        return None
    if code != WAIT_TIMEOUT:
        raise win.WinError(win.get_last_error())
    size = wt.DWORD(32768)
    name = win.create_unicode_buffer(size.value)
    if not image_name(handle, 0, name, win.byref(size)):
        error = win.get_last_error()
        if error != 21:  # ERROR_NOT_READY after a volume was remounted
            raise win.WinError(error)
        # Keep the process handle open and cross-check the original NT image
        # suffix against the full DOS path obtained independently via WMI.
        size.value = len(name)
        if not image_name(handle, 1, name, win.byref(size)):
            raise win.WinError(win.get_last_error())
        shell = Path(os.environ["SystemRoot"]) / "System32/WindowsPowerShell/v1.0/powershell.exe"
        command = ("[Console]::OutputEncoding=[Text.Encoding]::UTF8; "
                   f"(Get-CimInstance Win32_Process -Filter 'ProcessId={int(pid)}').ExecutablePath")
        path = subprocess.check_output([shell, "-NoProfile", "-NonInteractive", "-Command", command],
                                       encoding="utf-8-sig", creationflags=subprocess.CREATE_NO_WINDOW,
                                       timeout=10).strip()
        if not Path(path).is_absolute() or name.value.split("\\", 3)[-1] != path[3:] or wait(handle, 0) != WAIT_TIMEOUT:
            raise win.WinError(error)
        name.value = path
    created, exited, kernel_time, user_time = (wt.FILETIME() for _ in range(4))
    if not process_times(handle, *(win.byref(value) for value in (created, exited, kernel_time, user_time))):
        raise win.WinError(win.get_last_error())
    return {"pid": pid, "exe": str(Path(name.value).resolve()),
            "created": (created.dwHighDateTime << 32) | created.dwLowDateTime}


def identify(pid):
    with process_handle(pid) as handle:
        return identity(handle, pid)


def signal_stop(record):
    pid = record["pid"]
    with process_handle(pid) as handle:
        current = identity(handle, pid)
        if current is None:
            return
        if current != record:
            raise RuntimeError(f"PID {pid} no longer matches the managed process")
        free_console()
        if not attach_console(pid):
            raise RuntimeError(f"cannot attach to the private console of PID {pid}")
        try:
            pids = (wt.DWORD * 32)()
            count = console_processes(pids, len(pids))
            if count > len(pids) or set(pids[:count]) != {pid, os.getpid()}:
                raise RuntimeError(f"PID {pid} does not own a private console")
            if not ignore_ctrl_c(None, True) or not send_ctrl_c(0, 0):
                raise win.WinError(win.get_last_error())
            time.sleep(.1)
        finally:
            free_console()
            ignore_ctrl_c(None, False)


def graceful_stop(record, timeout):
    pid = record["pid"]
    with process_handle(pid) as handle:
        current = identity(handle, pid)
        if current is None:
            return
        if current != record:
            raise RuntimeError(f"PID {pid} no longer matches the managed process")
        # Console attachment changes inherited standard handles on Windows.
        # Keep it out of the process that will launch the replacement.
        result = subprocess.run(
            [sys.executable, Path(__file__).resolve(), "--signal-managed-process"],
            input=json.dumps(record), capture_output=True, encoding="utf-8",
            env={**os.environ, "PYTHONIOENCODING": "utf-8"},
            creationflags=subprocess.CREATE_NO_WINDOW, timeout=10,
        )
        if result.returncode:
            raise RuntimeError(result.stderr.strip() or f"could not signal PID {pid}")
        if wait(handle, int(timeout * 1000)) != 0:
            raise RuntimeError(f"PID {pid} did not complete graceful shutdown")

def listeners(port):
    data = subprocess.check_output(
        ["netstat.exe", "-ano", "-p", "tcp"], creationflags=subprocess.CREATE_NO_WINDOW,
        encoding="ascii", errors="replace",
    )
    return {int(fields[-1]) for line in data.splitlines() if len(fields := line.split()) == 5
            and fields[1].endswith(f":{port}") and fields[3] == "LISTENING"}


def eventually(check, seconds, problem):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        try:
            if check():
                return
        except (OSError, ValueError):
            pass
        time.sleep(.25)
    raise RuntimeError(problem)


class Runtime:
    def __init__(self, path):
        self.manager = Path(__file__).resolve()
        self.live = path.resolve()
        self.state_path = self.live / "managed-runtime.json"
        self.config = self.live / "apibond.json"
        self.event_config = self.live / "ruvent-server.json"
        self.admin_secret = self.live / "admin-token.dpapi"
        self.app = read_json(self.config)
        self.events = events = read_json(self.event_config)
        event_addr = events["listen"]
        if self.app["events"]["servers"] != [event_addr]:
            raise RuntimeError("events.servers must point to this release's dedicated event server")
        self.ports = {"server": self.port(event_addr), "gateway": self.port(self.app["listen"])}
        self.sha = sha256(self.config.read_bytes()).hexdigest()
        self.state = read_json(self.state_path) if self.state_path.exists() else {"processes": {}, "releases": {}}
        if (self.live / "protection.required").exists() and not self.state.get("protection"):
            raise RuntimeError("missing protected runtime state")

    @staticmethod
    def port(address):
        return int(address.rsplit(":", 1)[1])

    def save(self):
        replace_file(self.state_path, (json.dumps(self.state, indent=2) + "\n").encode("utf-8"))

    def env(self):
        env = os.environ.copy()
        backend_secrets = self.live / "backend-env.dpapi"
        if backend_secrets.is_file():
            for name, value in json.loads(dpapi(backend_secrets.read_bytes(), unprotect_data)).items():
                env.setdefault(name, value)
        name = self.app["events"].get("token_env")
        token_file = self.live / "token"
        if name and token_file.is_file():
            env[name] = token_file.read_text(encoding="utf-8-sig").strip()
        if self.admin_secret.is_file():
            env["APIBOND_ADMIN_TOKEN"] = dpapi(self.admin_secret.read_bytes(), unprotect_data).decode("utf-8")
        return env

    def exe(self, name, label):
        releases = (self.live / "releases").resolve()
        if not label:
            raise RuntimeError(f"select a release for {name} with --release")
        if Path(label).name != label:
            raise ValueError("a release name must be a single directory name")
        release = (releases / label).resolve(strict=True)
        if release.parent != releases:
            raise ValueError("release must be directly inside releases")
        executable = (release / EXECUTABLES[name]).resolve(strict=True)
        if executable.parent != release or not executable.is_file():
            raise ValueError("expected a release-owned executable")
        manifest = release / "binaries.json"
        if manifest.is_file():
            expected = read_json(manifest).get(executable.name)
            with executable.open("rb") as binary:
                if file_digest(binary, "sha256").hexdigest() != expected:
                    raise ValueError(f"{executable.name} does not match binaries.json")
        return executable

    def component(self, name):
        record = self.state["processes"].get(name)
        return record if record is not None and identify(record["pid"]) == record else None

    def has_listener(self, name):
        record = self.component(name)
        return bool(record and listeners(self.ports[name]) == {record["pid"]})

    def get(self, endpoint, headers=None):
        url = f"http://127.0.0.1:{self.ports['gateway']}{endpoint}"
        with HTTP.open(urllib.request.Request(url, headers=headers or {}), timeout=2) as response:
            return json.load(response)

    def gateway_probe(self, endpoint):
        try:
            return self.get(endpoint)
        except HTTPError as error:
            error.close()
            key = self.env().get("APIBOND_ADMIN_TOKEN") if error.code == 401 else None
            if not key:
                raise
        return self.get(f"/admin{endpoint}", {"Authorization": f"Bearer {key}"})

    def ready(self):
        if not self.has_listener("server") or not self.has_listener("gateway") or not self.component("worker"):
            return False
        return self.gateway_probe("/healthz").get("event_servers_observed", 0) == 1 and self.gateway_probe("/status")["config"]["sha256"] == self.sha

    def drain(self):
        samples = 0

        def idle():
            nonlocal samples
            state = self.gateway_probe("/status")
            samples = samples + 1 if all(not row["active"] and not row["queued"] for row in state["backends"]) else 0
            return samples >= 3

        eventually(idle, 60, "gateway requests did not drain")

    def spawn(self, label, name, exe, env):
        info = subprocess.STARTUPINFO()
        info.dwFlags |= subprocess.STARTF_USESHOWWINDOW
        info.wShowWindow = subprocess.SW_HIDE
        logs = self.live / "runtime-logs"
        protected = self.state.get("protection")
        if protected:
            logs = Path(protected["home"])
        logs.mkdir(exist_ok=True)
        prefix = f"{label}-{name}-{uuid4().hex[:8]}"
        args = [self.event_config] if name == "server" else ["--config", self.config]
        with (logs / f"{prefix}.stdout.log").open("xb") as stdout, (logs / f"{prefix}.stderr.log").open("xb") as stderr:
            child = subprocess.Popen([exe, *args], cwd=ROOT, env=env, startupinfo=info,
                                     creationflags=subprocess.CREATE_NEW_CONSOLE, stdin=subprocess.DEVNULL,
                                     stdout=stdout, stderr=stderr)
        record = identify(child.pid)
        if record is None:
            raise RuntimeError(f"{name} exited while starting; see {prefix}.stderr.log")
        self.state["processes"][name] = record
        self.state["releases"][name] = label
        self.save()
        if protected:
            import ruvent_recovery
            ruvent_recovery.arm(self, name, child, logs / f"{prefix}.stderr.log")

    def targets(self, names, release):
        return [(name, label, self.exe(name, label)) for name in names
                for label in (release or self.state["releases"].get(name),)]

    def start(self, targets, automatic=False):
        names = {name for name, _, _ in targets}
        env = self.env()
        for name, label, exe in targets:
            current = self.component(name)
            if current and Path(current["exe"]) != exe:
                raise RuntimeError(f"{name} is still running a different release")
            if not current and name in self.ports and listeners(self.ports[name]):
                raise RuntimeError(f"{name} port {self.ports[name]} has an unmanaged listener")
            if name in ("worker","gateway") and not current:
                subprocess.run([exe, "--config", self.config, "--check"], cwd=ROOT, env=env,
                               creationflags=subprocess.CREATE_NO_WINDOW, check=True, timeout=20)
        if "server" not in names and not self.has_listener("server"):
            raise RuntimeError("start the release-owned event server before its consumers")
        for name, label, exe in targets:
            if not self.component(name):
                if name == "server" and self.state.get("protection"):
                    import ruvent_recovery
                    ruvent_recovery.preflight(self, exe, automatic)
                    if self.component(name) or listeners(self.ports[name]):
                        raise RuntimeError("event server changed during preflight")
                self.spawn(label, name, exe, env)
            if name == "server":
                eventually(lambda: self.has_listener("server"), 15, "event server did not open its listener")
        if "gateway" in names and not automatic:
            eventually(self.ready, 35, "gateway and worker did not become ready")

    def stop(self, names, skip_drain=False):
        gateway = self.component("gateway")
        if names == TARGETS["server"] and (gateway or self.component("worker")):
            raise RuntimeError("stop the managed apps before stopping their event server")
        if gateway and not skip_drain:
            self.drain()
        grace = self.app.get("transport", {}).get("shutdown_timeout_secs", 30)
        for name in reversed(names):
            if self.component(name):
                graceful_stop(self.state["processes"][name], max(grace + 5, 20))
            self.state["processes"].pop(name, None)
            self.state.get("monitors", {}).pop(name, None)
            self.save()

    def adopt(self, release, gateway_pid, worker_pid):
        for name, pid in (("gateway", gateway_pid), ("worker", worker_pid)):
            if self.component(name):
                raise RuntimeError(f"{name} is already managed")
            exe = self.exe(name, release)
            record = identify(pid)
            if not record or Path(record["exe"]) != exe:
                raise RuntimeError(f"{name} PID does not match the release image")
            if name == "gateway" and listeners(self.ports[name]) != {pid}:
                raise RuntimeError("gateway PID is not serving the configured port")
            self.state["processes"][name] = record
            self.state["releases"][name] = release
        self.save()

    def status(self):
        return {name: {"process": self.component(name), "release": self.state["releases"].get(name),
                        "port": self.ports.get(name)} for name in COMPONENTS}


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("--live-dir", type=Path, default=ROOT / "work/live")
    parser.add_argument("action", choices=["start","stop","restart","status","adopt","set-admin-token","recover"])
    parser.add_argument("--generation", type=int)
    parser.add_argument("--component", choices=TARGETS, default="all")
    parser.add_argument("--release")
    parser.add_argument("--gateway-pid", type=int)
    parser.add_argument("--worker-pid", type=int)
    parser.add_argument("--skip-drain", action="store_true", help="skip waiting for idle before graceful shutdown")
    args = parser.parse_args()
    if args.skip_drain and args.action not in ("stop", "restart"):
        parser.error("--skip-drain applies only to stop and restart")

    if args.action == "recover" and (not args.generation or args.component not in COMPONENTS):
        parser.error("recover requires one component and its process creation time")
    with locked(args.live_dir / ".runtime.lock"):
        runtime = Runtime(args.live_dir)
        names = TARGETS[args.component]
        if args.action == "recover":
            import ruvent_recovery
            ruvent_recovery.recover(runtime, args.component, args.generation, eventually)
            return
        if args.action in ("start","restart"):
            targets = runtime.targets(names, args.release)
            if args.action == "restart":
                runtime.stop(names, skip_drain=args.skip_drain)
            runtime.start(targets)
        elif args.action == "stop":
            runtime.stop(names, skip_drain=args.skip_drain)
        elif args.action == "adopt":
            if not (args.release and args.gateway_pid and args.worker_pid):
                parser.error("adopt requires --release, --gateway-pid and --worker-pid")
            runtime.adopt(args.release,args.gateway_pid,args.worker_pid)
        elif args.action == "set-admin-token":
            token = sys.stdin.buffer.read().rstrip(b'\r\n')
            if not token:
                parser.error("provide the admin token on stdin")
            replace_file(runtime.admin_secret, dpapi(token, protect_data))
            return
        print(json.dumps(runtime.status(), indent=2))


if __name__ == "__main__":
    try:
        if sys.argv[1:] == ["--signal-managed-process"]:
            signal_stop(json.load(sys.stdin))
        else:
            main()
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
