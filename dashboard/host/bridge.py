"""Loopback-only HTTP bridge for a single native APIBond installation."""

import argparse
import hmac
import json
import re
import sqlite3
import subprocess
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Lock, Thread
from time import time
from uuid import uuid4

from mesh_checks import MAX_IMAGE, serve_mesh
from media_checks import VIDEO_ROUTE, serve_video
from runtime import Runtime
from service_checks import MAX_AUDIO_BASE64, TESTS, prepare_test
from settings import Settings, SettingsError
from telemetry import Telemetry
from tool_profiles import public_profiles


ROOT = Path(__file__).resolve().parents[2]
DASHBOARD = ROOT / "dashboard"
TOKEN_PATTERN = re.compile(r"^[A-Za-z0-9_-]{43}$")


class Bridge:
    def __init__(self, runtime, token, telemetry=None):
        self.runtime = runtime
        self.token = f"Bearer {token}".encode()
        self.lock = Lock()
        self.last_restart = None
        self.testing = False
        self.settings = Settings(runtime)
        self.settings_job = None
        self.telemetry = telemetry

    def busy(self):
        return (self.testing or self.last_restart and self.last_restart["state"] == "running"
                or self.settings_job and self.settings_job["state"] == "running")

    def status(self):
        with self.lock:
            restart = self.last_restart
            try:
                components = None if restart and restart["state"] == "running" else self.runtime.status()
            except (OSError, ValueError, TypeError, KeyError, subprocess.SubprocessError):
                components = None
        port = self.runtime.gateway_port()
        return {"components": components, "gateway": self.runtime.health(port),
                **self.runtime.routing_status(port), "restart": restart}

    def restart(self):
        with self.lock:
            if self.busy():
                return 409, {"error": "busy"}
            self.last_restart = {"state": "running"}
            Thread(target=self._restart, daemon=True).start()
        return 202, {"state": "running"}

    def _restart(self):
        try:
            error = self.runtime.restart()
        except (OSError, subprocess.SubprocessError):
            error = "restart_failed"
        with self.lock:
            self.last_restart = {"state": "failed", "error": error} if error else {"state": "succeeded"}

    def edit(self, endpoint, body):
        profile = endpoint.startswith("/tools-")
        if endpoint.endswith("-read"):
            model = body.get("model")
            if profile and not isinstance(model, str):
                return 400, {"error": "invalid_request"}
            with self.lock:
                if self.settings_job and self.settings_job["state"] == "running":
                    return 409, {"error": "busy"}
                try:
                    return 200, self.settings.read(model if profile else None)
                except SettingsError as error:
                    return 409, {"error": str(error)}
                except (OSError, ValueError, KeyError, TypeError):
                    return 503, {"error": "settings_unavailable"}
        with self.lock:
            if self.busy():
                return 409, {"error": "busy"}
            job = {"id": uuid4().hex, "state": "running"}
            self.settings_job = job
            Thread(target=self._apply, args=(job["id"], body, profile), daemon=True).start()
            return 202, job

    def _apply(self, job_id, body, profile):
        try:
            mode = self.settings.apply(body, profile)
            result = {"state": "succeeded", "mode": mode}
        except SettingsError as error:
            result = {"state": "failed", "error": str(error)}
        except Exception:
            result = {"state": "failed", "error": "invalid_settings"}
        finally:
            with self.lock:
                self.settings_job = {"id": job_id, **result}

    def test(self, body):
        kind = body.get("kind")
        if kind == "connectivity" and set(body) == {"kind"}:
            port = self.runtime.gateway_port()
            return 200, {"kind": "connectivity", "health": self.runtime.health(port),
                         "models": self.runtime.models(port)}
        model = body.get("model")
        if kind == "chat":
            prompt, stream = body.get("prompt"), body.get("stream")
            if (set(body) != {"kind", "model", "prompt", "stream"}
                    or not isinstance(model, str) or not 0 < len(model) <= 200
                    or not isinstance(prompt, str) or not 0 < len(prompt.strip()) <= 1200
                    or not isinstance(stream, bool)):
                return 400, {"error": "invalid_request"}
        elif not isinstance(kind, str) or kind not in TESTS:
            return 400, {"error": "invalid_request"}
        with self.lock:
            if self.busy():
                return 409, {"error": "busy"}
            self.testing = True
        try:
            port = self.runtime.gateway_port()
            if kind == "chat":
                if model not in self.runtime.models(port)["chatIds"]:
                    return 400, {"error": "unknown_model"}
                return 200, self.runtime.chat(port, model, prompt, stream)
            try:
                prepared = prepare_test(body)
            except ValueError:
                return 400, {"error": "invalid_request"}
            if kind != "voices" and model not in self.runtime.models(port)["apiIds"][kind]:
                return 400, {"error": "unknown_model"}
            return 200, self.runtime.service_check(port, kind, model, prepared)
        finally:
            with self.lock:
                self.testing = False


def handler(bridge):
    class Handler(BaseHTTPRequestHandler):
        timeout = 8

        def log_message(self, *_args):
            pass

        def reply(self, status, body):
            payload = json.dumps(body, ensure_ascii=False).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "application/json; charset=utf-8")
            self.send_header("Cache-Control", "no-store")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        def authenticated(self):
            supplied = self.headers.get("Authorization", "").encode("latin-1")
            if not hmac.compare_digest(supplied, bridge.token):
                self.reply(401, {"error": "unauthorized"})
                return False
            return True

        def do_GET(self):
            if not self.authenticated():
                return
            if self.path == "/ping":
                self.reply(200, {"service": "apibond-dashboard-bridge"})
            elif self.path == "/settings-job":
                with bridge.lock:
                    job = bridge.settings_job
                self.reply(200, job)
            elif self.path == "/tools":
                self.reply(200, public_profiles(bridge.settings.path))
            elif self.path == "/status":
                self.reply(200, bridge.status())
            elif self.path in ("/telemetry", "/token-usage"):
                try:
                    if bridge.telemetry is None:
                        raise ValueError("telemetry unconfigured")
                    read = bridge.telemetry.token_usage if self.path == "/token-usage" else bridge.telemetry.snapshot
                    self.reply(200, read(int(time() * 1000)))
                except (ValueError, sqlite3.Error):
                    self.reply(503, {"error": "telemetry_unavailable"})
            elif self.path == "/models":
                self.reply(200, bridge.runtime.models(bridge.runtime.gateway_port()))
            elif self.path == "/tokens":
                self.tokens()
            elif self.path == "/voices":
                self.reply(200, bridge.runtime.voices(bridge.runtime.gateway_port()))
            elif self.path == "/classifiers":
                self.reply(200, bridge.runtime.classifiers(bridge.runtime.gateway_port()))
            elif match := VIDEO_ROUTE.fullmatch(self.path):
                serve_video(self, bridge.runtime, *match.groups())
            else:
                self.reply(404, {"error": "not_found"})

        def do_POST(self):
            if not self.authenticated():
                return
            edits = ("/settings-read", "/settings-save", "/tools-read", "/tools-save")
            if self.path not in ("/restart", "/test", "/mesh", "/tokens", *edits):
                self.reply(404, {"error": "not_found"})
                return
            try:
                length = int(self.headers.get("Content-Length", "0"))
                limit = MAX_AUDIO_BASE64 + 8192 if self.path == "/test" else 2 * 1024 * 1024 if self.path in (*edits, "/tokens") else 8192
                if self.path == "/mesh":
                    limit = 4 * ((MAX_IMAGE + 2) // 3) + 8192
                if not 0 < length <= limit or self.headers.get_content_type() != "application/json":
                    raise ValueError("invalid request body")
                body = json.loads(self.rfile.read(length))
                if not isinstance(body, dict) or (self.path == "/restart" and body):
                    raise ValueError("invalid request body")
            except (OSError, ValueError):
                self.reply(400, {"error": "invalid_request"})
                return
            if self.path == "/mesh":
                serve_mesh(self, bridge, body)
            elif self.path in edits:
                self.reply(*bridge.edit(self.path, body))
            elif self.path == "/tokens":
                self.tokens(body)
            else:
                self.reply(*(bridge.restart() if self.path == "/restart" else bridge.test(body)))

        def tokens(self, body=None):
            status, result = bridge.runtime.admin("/admin/tokens", bridge.runtime.gateway_port(), body)
            self.reply(503 if status == 401 else status, result)

    return Handler


def read_token(env_file):
    for line in env_file.read_text(encoding="utf-8").splitlines():
        key, _, value = line.partition("=")
        if key == "APIBOND_BRIDGE_TOKEN" and TOKEN_PATTERN.fullmatch(value):
            return value
    raise ValueError("The dashboard bridge token is missing or invalid")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--env-file", type=Path, default=DASHBOARD / "apps/dashboard/docker/.env")
    parser.add_argument("--live-dir", type=Path, default=ROOT / "work/live")
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--telemetry-interval", type=int, default=15)
    parser.add_argument("--telemetry-db", type=Path, default=DASHBOARD / "work" / "telemetry.sqlite3")
    args = parser.parse_args()
    if args.telemetry_interval <= 0:
        parser.error("--telemetry-interval must be positive")
    runtime = Runtime(ROOT / "deploy/apibond-live.py", args.live_dir.resolve())
    bridge = Bridge(runtime, read_token(args.env_file), Telemetry(runtime, args.telemetry_db, args.telemetry_interval))
    with ThreadingHTTPServer(("127.0.0.1", args.port), handler(bridge)) as server:
        try:
            bridge.telemetry.start()
        except (OSError, sqlite3.Error) as error:
            print(f"Model statistics unavailable: {error}")
        server.serve_forever()


if __name__ == "__main__":
    main()
