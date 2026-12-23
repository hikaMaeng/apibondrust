"""Dashboard Windows task. Never calls the APIBond inference or routing endpoints."""

import http.client
import json
import os
from pathlib import Path
import socket
import subprocess
import time


def healthy(port, bridge):
    client = http.client.HTTPConnection("127.0.0.1", port, timeout=4)
    try:
        # The bridge checks its token before routing. Do not store or transmit
        # a credential from a background health probe.
        client.request("GET", "/ping" if bridge else "/health")
        response = client.getresponse()
        data = json.loads(response.read(4096))
        if bridge:
            return response.status == 401 and data == {"error": "unauthorized"}
        return response.status == 200 and data == {"status": "ok", "service": "dashboard"}
    except (OSError, ValueError, http.client.HTTPException):
        return False
    finally:
        client.close()


def run(args):
    return subprocess.check_output(args, cwd=Path(__file__).parent, stdin=subprocess.DEVNULL,
                                   stderr=subprocess.PIPE, encoding="utf-8", errors="replace",
                                   creationflags=subprocess.CREATE_NO_WINDOW, timeout=32)


def repair_web(config):
    # Inspect only ownership, port, and health. Never dump the environment.
    docker = config["docker"]
    template = ('{{json .Id}} {{json .Config.Labels}} {{json .State.Status}} '
                '{{json .State.Health.Status}} {{json .State.ExitCode}} {{json .NetworkSettings.Ports}}')
    payload = run([docker, "--context", config["context"], "inspect", "--type", "container",
                   "--format", template, "apibonddashboard"])
    decoder = json.JSONDecoder()
    values = []
    while payload.strip():
        payload = payload.lstrip()
        value, pos = decoder.raw_decode(payload)
        values.append(value)
        payload = payload[pos:]
    cid, labels, status, health, code, ports = values
    if (labels.get("com.docker.compose.project") != "apibond"
            or labels.get("com.docker.compose.service") != "dashboard"
            or Path(labels.get("com.docker.compose.project.working_dir", "")) != Path(config["base"])
            or len(cid) != 64):
        return "wrong-owner"
    if status == "running" and health == "unhealthy":
        local = {"HostIp": "127.0.0.1", "HostPort": str(config["web"])}
        if not any(local in (bindings or []) for bindings in ports.values()):
            return "wrong-port"
        action = ["restart", "--time", "12"]
    elif status == "exited" and code not in (0, 137, 143):
        action = ["start"]
    else:
        return "left-" + status + "-" + health
    if healthy(config["web"], False):
        return "already-up"
    run([docker, "--context", config["context"], *action, cid])
    return action[0]


def repair_bridge(config):
    # A busy, hanging or foreign listener must not be terminated.
    try:
        with socket.create_connection(("127.0.0.1", config["bridge"]), timeout=2):
            return "listener-present"
    except ConnectionRefusedError:
        pass
    base = Path(config["base"])
    if not (base / "apps/dashboard/docker/.env").is_file():
        return "missing-installation"
    run([config["shell"], "-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden",
         "-File", str(base / "start-dashboard.ps1"), "-BridgeOnly"])
    return "started"


def tick(config, state, now, emit):
    for name, fix in (("web", repair_web), ("bridge", repair_bridge)):
        service = state.setdefault(name, {"failures": 0, "attempts": []})
        if healthy(config[name], name == "bridge"):
            if service["failures"]:
                emit(name, "healthy")
            service["failures"] = 0
            continue
        service["failures"] += 1
        if service["failures"] == 1:
            emit(name, "probe-failed")
        if service["failures"] < 3:
            continue
        recent = [t for t in service["attempts"] if now - t < 900]
        if len(recent) >= 2:
            continue
        service["attempts"] = recent + [now]
        service["failures"] = 0
        try:
            emit(name, fix(config))
        except (OSError, ValueError, TypeError, KeyError, subprocess.SubprocessError) as error:
            emit(name, type(error).__name__)


def main():
    home = Path(__file__).resolve().parent
    config = json.loads((home / "dashboard.json").read_bytes())
    filename = home / "status.json"
    state = json.loads(filename.read_bytes()) if filename.exists() else {}

    def emit(name, event):
        with (home / "events.jsonl").open("a", encoding="utf-8") as f:
            print(json.dumps({"at": time.time(), "component": name, "event": event}), file=f)

    while True:
        if not (home / "maintenance").exists():
            tick(config, state, time.time(), emit)
            state.update(checked=time.time(), pid=os.getpid())
            tmp = filename.with_suffix(".tmp")
            tmp.write_text(json.dumps(state), encoding="utf-8")
            tmp.replace(filename)
        time.sleep(60)


if __name__ == "__main__":
    main()
