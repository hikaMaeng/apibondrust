"""Authenticated edits to the managed APIBond installation."""

from hashlib import sha256
from importlib.util import module_from_spec, spec_from_file_location
import json
import subprocess
from urllib.error import HTTPError
from urllib.request import Request
from uuid import uuid4

from tool_profiles import checked_file, parse_profile, profile_files


class SettingsError(Exception):
    pass


def encode(value):
    return (json.dumps(value, ensure_ascii=False, indent=2, allow_nan=False) + "\n").encode("utf-8")


def revision(raw):
    return sha256(raw).hexdigest() if raw is not None else None


def read_json(raw):
    return json.loads(raw.decode("utf-8-sig"))


def editable_profile(path):
    if path.name.lower() in {"ruvent-server.json", "managed-runtime.json"}:
        raise SettingsError("profile_conflict")
    raw = checked_file(path)
    if raw is not None:
        try:
            document = read_json(raw)
        except ValueError:
            return raw
        if isinstance(document, dict) and "mcpServers" not in document and any(
                key in document for key in ("listen", "events", "processes", "schema_version")):
            raise SettingsError("profile_conflict")
    return raw


def model_candidate(previous, body):
    models = body["models"]
    backends = body["backends"]
    if not isinstance(models, dict) or not isinstance(backends, dict):
        raise SettingsError("invalid_settings")
    profile_files(models)
    moves = body.get("renames", {})
    if (not isinstance(moves, dict) or any(not isinstance(name, str) for name in moves.values())
            or len(set(moves.values())) != len(moves)
            or any(old not in previous["models"] or old in models or new not in models
                   or new in previous["models"] for old, new in moves.items())):
        raise SettingsError("invalid_settings")
    routing = dict(previous.get("routing", {}))
    if "auto" in body:
        if body["auto"] is None:
            routing.pop("auto", None)
        elif isinstance(body["auto"], dict):
            routing["auto"] = dict(body["auto"])
        else:
            raise SettingsError("invalid_settings")
    if isinstance(routing.get("auto"), dict):
        auto = dict(routing["auto"])
        for key in ("baseline_model", "economy_model"):
            if isinstance(auto.get(key), str) and auto[key] in moves:
                auto[key] = moves[auto[key]]
        routing["auto"] = auto
    if "default_models" in routing:
        routing["default_models"] = {api: moves.get(alias, alias) for api, alias in routing["default_models"].items()
                                     if moves.get(alias, alias) in models}
    result = {**previous, "models": models, "backends": backends}
    if routing or "routing" in previous:
        result["routing"] = routing
    if "decisions" in body:
        if body["decisions"] is None:
            result.pop("decisions", None)
        elif isinstance(body["decisions"], dict):
            result["decisions"] = body["decisions"]
        else:
            raise SettingsError("invalid_settings")
    return result, moves


class Settings:
    def __init__(self, runtime):
        self.runtime = runtime
        self.manager = None

    @property
    def path(self):
        return self.runtime.live_dir

    @property
    def config(self):
        return self.path / "apibond.json"

    def native(self):
        if self.manager is None:
            spec = spec_from_file_location("apibond_live_manager", self.runtime.manager)
            module = module_from_spec(spec)
            spec.loader.exec_module(module)
            self.manager = module
        return self.manager

    def admin_key(self):
        native = self.native()
        protected = (self.path / "admin-token.dpapi").read_bytes()
        return native.dpapi(protected, native.unprotect_data)

    def read(self, alias=None):
        raw = self.config.read_bytes()
        config = read_json(raw)
        current = revision(raw)
        if alias is None:
            return {"revision": current, "models": config["models"], "backends": config["backends"],
                    "auto": config.get("routing", {}).get("auto"), "decisions": config.get("decisions")}
        name = profile_files(config["models"]).get(alias)
        if name is None:
            raise SettingsError("unknown_model")
        profile = editable_profile(self.path / name)
        return {"revision": current, "profileRevision": revision(profile), "file": name,
                "text": profile.decode("utf-8-sig") if profile is not None else None}

    def profile_changes(self, before, after, moves):
        old = profile_files(before)
        new = profile_files(after)
        # Compare physical destinations case-insensitively on Windows.
        prior = {name.lower(): (name, editable_profile(self.path / name)) for name in old.values()}
        desired = {}
        reverse = {new_alias: old_alias for old_alias, new_alias in moves.items()}
        for alias, name in new.items():
            source = old.get(reverse.get(alias, alias))
            prior_entry = prior.get(name.lower())
            if prior_entry is None:
                existing = editable_profile(self.path / name)
                if existing is not None:
                    raise SettingsError("profile_conflict")
            value = prior[source.lower()][1] if source is not None else None
            desired[name.lower()] = (name, value)
        result = {}
        for key in prior.keys() | desired.keys():
            previous_name, previous_raw = prior.get(key, (key, None))
            name, value = desired.get(key, (previous_name, None))
            if value != previous_raw:
                result[self.path / name] = (previous_raw, value)
        return result

    def validate_main(self, native, runtime, targets, raw):
        temp = self.path / f".dashboard-check-{uuid4().hex}.json"
        try:
            native.replace_file(temp, raw)
            for _, _, executable in targets:
                result = subprocess.run([executable, "--config", temp, "--check"], cwd=native.ROOT,
                                        env=runtime.env(), capture_output=True, stdin=subprocess.DEVNULL,
                                        creationflags=subprocess.CREATE_NO_WINDOW, timeout=20)
                if result.returncode:
                    raise SettingsError("native_validation_failed")
        finally:
            temp.unlink(missing_ok=True)

    def reload(self, native, runtime, key):
        url = f"http://127.0.0.1:{runtime.ports['gateway']}/admin/reload"
        try:
            with native.HTTP.open(Request(url, data=b"", headers={"Authorization": f"Bearer {key}"}), timeout=32) as response:
                return response.status, json.load(response)
        except HTTPError as error:
            with error:
                try:
                    return error.code, json.load(error)
                except ValueError:
                    return error.code, {}

    def write(self, native, path, raw):
        if raw is None:
            path.unlink(missing_ok=True)
        else:
            native.replace_file(path, raw)

    def apply(self, body, profile=False):
        native = self.native()
        with native.locked(self.path / ".runtime.lock"):
            runtime = native.Runtime(self.path)
            current = self.config.read_bytes()
            if body.get("revision") != revision(current):
                raise SettingsError("stale_settings")
            if not runtime.ready():
                raise SettingsError("native_not_ready")
            before = read_json(current)
            targets = runtime.targets(native.TARGETS["apps"], None)
            changes = {}
            force_restart = profile
            if profile:
                filename = profile_files(before["models"]).get(body.get("model"))
                if filename is None:
                    raise SettingsError("unknown_model")
                path = self.path / filename
                previous = editable_profile(path)
                if body.get("profileRevision") != revision(previous):
                    raise SettingsError("stale_settings")
                value = body["text"]
                if value is not None:
                    if not isinstance(value, str):
                        raise SettingsError("invalid_settings")
                    value = value.encode("utf-8")
                    try:
                        parse_profile(value)
                    except (ValueError, KeyError, TypeError) as error:
                        raise SettingsError("invalid_profile") from error
                if previous != value:
                    changes[path] = (previous, value)
            else:
                after, moves = model_candidate(before, body)
                if after != before:
                    raw = encode(after)
                    self.validate_main(native, runtime, targets, raw)
                    changes = self.profile_changes(before["models"], after["models"], moves)
                    changes[self.config] = (current, raw)
                    if before.get("events", {}).get("slots") is None:
                        def capacity(config):
                            return sum(node.get("capacity", 64) for node in config["backends"].values())
                        force_restart = capacity(before) != capacity(after)
            if not changes:
                return "unchanged"
            return self.commit(native, runtime, targets, changes, force_restart)

    def commit(self, native, runtime, targets, changes, force_restart):
        backup = self.path / ".dashboard-settings" / uuid4().hex
        (backup / "before").mkdir(parents=True)
        manifest = {}
        for path, (previous, _) in changes.items():
            if previous is not None:
                native.replace_file(backup / "before" / path.name, previous)
            manifest[path.name] = previous is not None
        native.replace_file(backup / "manifest.json", encode(manifest))
        written = []
        stopped = False
        reload_attempted = False
        try:
            if not force_restart and len(changes) == 1 and runtime.admin_secret.is_file():
                key = self.admin_key().decode("ascii")
                previous, new = changes[self.config]
                if self.config.read_bytes() != previous:
                    raise SettingsError("stale_settings")
                self.write(native, self.config, new)
                written.append(self.config)
                reload_attempted = True
                status, reply = self.reload(native, runtime, key)
                if status == 200 and reply.get("sha256") == revision(new):
                    fresh = native.Runtime(self.path)
                    native.eventually(fresh.ready, 10, "reload did not converge")
                    return "reloaded"
                if status not in (401, 404) and (status != 409 or reply.get("error") != "restart_required"):
                    raise SettingsError("reload_rejected")
                self.write(native, self.config, previous)
                written.clear()
                reload_attempted = False
            runtime.drain()
            for path, (previous, _) in changes.items():
                actual = path.read_bytes() if path == self.config else editable_profile(path)
                if actual != previous:
                    raise SettingsError("stale_settings")
            stopped = True
            runtime.stop(native.TARGETS["apps"], skip_drain=True)
            for path, (_, new) in changes.items():
                self.write(native, path, new)
                written.append(path)
            native.Runtime(self.path).start(targets)
            return "restarted"
        except Exception as error:
            try:
                unexpected = False
                for path in reversed(written):
                    previous, wanted = changes[path]
                    actual = path.read_bytes() if path == self.config else editable_profile(path)
                    if actual not in (previous, wanted):
                        unexpected = True
                        continue
                    self.write(native, path, changes[path][0])
                if unexpected:
                    raise SettingsError("recovery_required")
                if stopped:
                    rollback = native.Runtime(self.path)
                    try:
                        ready = rollback.ready()
                    except (OSError, ValueError, KeyError):
                        ready = False
                    if not ready:
                        rollback.stop(native.TARGETS["apps"], skip_drain=True)
                        native.Runtime(self.path).start(targets)
                elif reload_attempted and not runtime.ready():
                    status, _ = self.reload(native, runtime, key)
                    if status != 200 or not runtime.ready():
                        raise SettingsError("recovery_required")
            except Exception as rollback_error:
                raise SettingsError("recovery_required") from rollback_error
            if isinstance(error, SettingsError):
                raise
            if "gateway requests did not drain" in str(error):
                raise SettingsError("drain_timeout") from error
            raise SettingsError("apply_failed") from error
