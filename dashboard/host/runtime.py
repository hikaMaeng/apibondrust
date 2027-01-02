"""Restricted access to the native manager and loopback gateway."""

import json
import subprocess
import sys
from time import monotonic
from urllib.error import HTTPError, URLError
from urllib.request import HTTPRedirectHandler, ProxyHandler, Request, build_opener

from classifier_inventory import inventory
from image_options import image_profile
from mesh_checks import MESH_OPTIONS
from model_routes import model_routes, model_specs, verified_config
from service_checks import ANTHROPIC_HEADERS, run_check
from settings import Settings


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *_args, **_kwargs):
        return None


HTTP = build_opener(ProxyHandler({}), NoRedirect())
COMPONENTS = ("gateway", "worker", "server")
MAX_RESPONSE = 512 * 1024


def elapsed(start):
    return round((monotonic() - start) * 1000)


def read_json(response, limit=MAX_RESPONSE):
    raw = response.read(limit + 1)
    if len(raw) > limit:
        raise ValueError("response too large")
    return json.loads(raw)


def classifier_catalog(origin):
    try:
        with HTTP.open(Request(f"{origin}/api/v1/models", headers={"Accept": "application/json"}), timeout=2) as response:
            data = read_json(response)
        models = data.get("models") if isinstance(data, dict) else None
        return models if isinstance(models, list) else None
    except HTTPError as error:
        error.close()
        return None
    except (OSError, ValueError):
        return None


def read_stream(response):
    pending = []
    size = 0
    output = []
    frames = 0
    done = False
    while line := response.readline(64 * 1024):
        size += len(line)
        if size > MAX_RESPONSE:
            break
        line = line.rstrip(b"\r\n")
        if line.startswith(b"data:"):
            pending.append(line[5:].lstrip(b" "))
        if line or not pending:
            continue
        payload = b"\n".join(pending)
        pending.clear()
        if payload == b"[DONE]":
            done = True
            break
        frame = json.loads(payload)
        frames += 1
        output.extend(choice.get("delta", {}).get("content") or ""
                      for choice in frame.get("choices", []))
    return "".join(output)[:8000], frames, done


class Runtime:
    def __init__(self, manager, live_dir):
        self.manager = manager
        self.live_dir = live_dir
        self.verified_specs = None
        self.settings = Settings(self)

    def _command(self, action, timeout=None):
        return subprocess.run(
            [sys.executable, str(self.manager), "--live-dir", str(self.live_dir), action],
            capture_output=True, stdin=subprocess.DEVNULL, timeout=timeout, check=False,
            encoding="utf-8", errors="replace",
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        )

    def status(self):
        result = self._command("status", timeout=5)
        if result.returncode:
            return None
        status = json.loads(result.stdout)
        return [
            {"name": name, "pid": (status[name]["process"] or {}).get("pid"),
             "port": status[name]["port"], "release": status[name]["release"]}
            for name in COMPONENTS
        ]

    def restart(self):
        result = self._command("restart")
        if not result.returncode:
            return None
        if "gateway requests did not drain" in result.stderr:
            return "drain_timeout"
        return "restart_failed"

    def _open(self, path, port, data=None, timeout=2, headers=None):
        if port is None or not 1 <= port <= 65535:
            raise ValueError("gateway port unavailable")
        body = data if isinstance(data, bytes) or data is None else json.dumps(data, ensure_ascii=False).encode("utf-8")
        return HTTP.open(Request(f"http://127.0.0.1:{port}{path}", data=body,
                                 headers={"Content-Type": "application/json", **(headers or {})}), timeout=timeout)

    def probe(self, path, port, headers=None, timeout=2):
        start = monotonic()
        code, data = None, {}
        try:
            with self._open(path, port, headers=headers, timeout=timeout) as response:
                code = response.status
                data = read_json(response)
        except HTTPError as error:
            code = error.code
            error.close()
        except (OSError, ValueError, URLError):
            pass
        return {"http": code, "ms": elapsed(start)}, data if isinstance(data, dict) else {}

    def admin(self, path, port, data=None, headers=None):
        limit = {"/admin/tokens": 2 * 1024 * 1024, "/admin/telemetry/drain": 10 * 1024 * 1024}.get(path, MAX_RESPONSE)
        try:
            key = self.settings.admin_key().decode("utf-8")
            with self._open(path, port, data, timeout=5,
                            headers={**(headers or {}), "Authorization": f"Bearer {key}"}) as response:
                return response.status, read_json(response, limit)
        except HTTPError as error:
            with error:
                try:
                    body = read_json(error, limit)
                except ValueError:
                    body = None
                return error.code, body if isinstance(body, dict) else {"error": "gateway_admin_request_failed"}
        except (OSError, ValueError):
            return 503, {"error": "gateway_admin_unavailable"}

    def gateway_port(self):
        try:
            config = json.loads((self.live_dir / "apibond.json").read_bytes())
            return int(config["listen"].rsplit(":", 1)[-1])
        except (OSError, KeyError, TypeError, ValueError, AttributeError):
            return None

    def health(self, port):
        start = monotonic()
        probe, data = self.probe("/healthz", port)
        if probe["http"] == 401:
            code, data = self.admin("/admin/healthz", port)
            probe = {"http": code, "ms": elapsed(start)}
        observed = data.get("event_servers_observed")
        return {**probe, "observed": observed if isinstance(observed, int) else None}

    def routing_status(self, port):
        probe, data = self.probe("/status", port)
        code = probe["http"]
        if code == 401:
            code, data = self.admin("/admin/status", port)
        if code != 200:
            return {"requests": None, "modelRoutes": model_routes({}, None)}
        config = data.get("config")
        fingerprint = config.get("sha256") if isinstance(config, dict) else None
        cached = self.verified_specs
        if cached is not None and cached[0] == fingerprint:
            specs = cached[1]
        else:
            specs = model_specs(self.live_dir / "apibond.json", fingerprint)
            if specs is not None:
                self.verified_specs = (fingerprint, specs)
        requests = None
        rows = data.get("backends")
        if isinstance(rows, list):
            try:
                requests = {name: sum(max(0, int(row[name])) for row in rows)
                            for name in ("active", "queued")}
            except (KeyError, TypeError, ValueError):
                pass
        return {"requests": requests, "modelRoutes": model_routes(data, specs)}

    def models(self, port):
        probe, data = self.probe("/v1/models", port)
        if probe["http"] == 401:
            _, data = self.admin("/admin/models", port)
            _, anthropic = self.admin("/admin/models?limit=1000", port, headers=ANTHROPIC_HEADERS)
        else:
            _, anthropic = self.probe("/v1/models?limit=1000", port, headers=ANTHROPIC_HEADERS)
        by_api = {}
        ids = set()
        for listing, fallback in ((data, "openai"), (anthropic, "anthropic")):
            rows = listing.get("data")
            for row in rows if isinstance(rows, list) else []:
                if not isinstance(row, dict) or not isinstance(row.get("id"), str):
                    continue
                ids.add(row["id"])
                metadata = row.get("apibond")
                apis = metadata.get("apis") if isinstance(metadata, dict) else [fallback]
                for api in apis if isinstance(apis, list) else []:
                    if isinstance(api, str):
                        by_api.setdefault(api, set()).add(row["id"])
        features = self.routing_status(port)["modelRoutes"].get("features", {})
        decision = (features.get("decisions") or {}).get("model")
        decisions = [decision] if isinstance(decision, str) and decision else []
        model_apis = {"responses": "responses", "messages": "anthropic", "embeddings": "embeddings",
                      "speech": "speech", "transcriptions": "transcriptions", "images": "images", "videos": "videos"}
        chat = by_api.get("openai", set())
        return {**probe, "ids": sorted(ids), "chatIds": sorted(chat - MESH_OPTIONS.keys()),
                "imageOptions": {k: profile for k in by_api.get("images", ()) if (profile := image_profile(k))},
                "meshOptions": {k: v for k, v in MESH_OPTIONS.items() if k in chat},
                "apiIds": {**{kind: sorted(by_api.get(api, [])) for kind, api in model_apis.items()},
                           "mesh": [alias for alias in MESH_OPTIONS if alias in chat],
                           "systemone": decisions, "decisions": decisions}}

    def service_check(self, port, kind, model, prepared):
        return run_check(self._open, port, kind, model, prepared)

    def video_content(self, path, port, byte_range):
        return self._open(path, port, timeout=30, headers={"Range": byte_range} if byte_range else None)

    def voices(self, port):
        probe, data = self.probe("/v1/audio/voices", port)
        rows = data.get("data")
        voices = []
        for row in rows if isinstance(rows, list) else []:
            if isinstance(row, dict) and isinstance(row.get("id"), str) and row["id"]:
                name = row.get("name")
                voices.append({"id": row["id"], "name": name if isinstance(name, str) else None})
        return {**probe, "voices": voices}

    def classifiers(self, port):
        probe, status = self.probe("/status", port)
        config = status.get("config")
        fingerprint = config.get("sha256") if probe["http"] == 200 and isinstance(config, dict) else None
        verified = verified_config(self.live_dir / "apibond.json", fingerprint)
        return inventory(verified, classifier_catalog)

    def chat(self, port, model, prompt, stream):
        start = monotonic()
        code, output, frames, done = None, "", 0 if stream else None, False
        try:
            body = {"model": model, "messages": [{"role": "user", "content": prompt}],
                    "stream": stream, "max_tokens": 160}
            with self._open("/v1/chat/completions", port, body, timeout=30) as response:
                code = response.status
                if stream and response.headers.get_content_type() == "text/event-stream":
                    output, frames, done = read_stream(response)
                elif not stream:
                    choice = read_json(response)["choices"][0]
                    output = (choice["message"].get("content") or "")[:8000]
                    done = True
        except HTTPError as error:
            code = error.code
            error.close()
        except (OSError, ValueError, KeyError, IndexError, TypeError, AttributeError):
            pass
        return {"kind": "chat", "model": model, "http": code, "ms": elapsed(start),
                "output": output, "frames": frames, "done": done, "stream": stream}
