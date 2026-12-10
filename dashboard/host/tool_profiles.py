"""Model sidecar filenames and MCP profile validation."""

from hashlib import sha256
import json
from pathlib import PureWindowsPath
import re
import stat
from urllib.parse import urlsplit

MAX_PROFILE_BYTES = 256 * 1024
DEVICES = {"CON", "PRN", "AUX", "NUL"} | {
    f"{prefix}{number}" for prefix in ("COM", "LPT") for number in range(1, 10)
}
HEADER_NAME = re.compile(r"^[!#$%&'*+.^_`|~0-9a-zA-Z-]+$")
RESERVED = {"host", "content-type", "accept", "content-length", "mcp-protocol-version", "mcp-session-id"}


def valid_id(value):
    return (isinstance(value, str) and 0 < len(value.encode("utf-8")) <= 512
            and not any(ord(char) < 32 or 127 <= ord(char) <= 159 for char in value))


def profile_files(aliases):
    used = {"apibond.json"}
    files = {}
    for alias in sorted(aliases):
        if not valid_id(alias):
            raise ValueError("invalid alias")
        name = f"{alias}.json"
        if (any(char in alias for char in '/\\:*?"<>|%') or len(alias.encode("utf-8")) > 200
                or alias in (".", "..") or alias.split(".")[0].upper() in DEVICES or name.lower() in used):
            name = f"%{sha256(alias.encode('utf-8')).hexdigest()}.json"
        used.add(name.lower())
        files[alias] = name
    return files


def checked_file(path):
    try:
        info = path.lstat()
    except FileNotFoundError:
        return None
    if (not stat.S_ISREG(info.st_mode)
            or getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT):
        raise ValueError("expected a regular file")
    with path.open("rb") as file:
        raw = file.read(MAX_PROFILE_BYTES + 1)
    if len(raw) > MAX_PROFILE_BYTES:
        raise ValueError("profile too large")
    return raw


def string_map(value):
    return isinstance(value, dict) and all(isinstance(item, str) for item in value.values())


def server_summary(name, config):
    if not isinstance(config, dict):
        raise ValueError("expected MCP server object")
    command, url, transport, cwd = (config.get(field) for field in ("command", "url", "type", "cwd"))
    args, env, headers = (config.get("args", []), config.get("env", {}), config.get("headers", {}))
    disabled = config.get("disabled", False)
    if (not all(item is None or isinstance(item, str) for item in (command, url, transport, cwd))
            or not isinstance(args, list) or not all(isinstance(arg, str) and "\0" not in arg for arg in args)
            or not string_map(env) or not string_map(headers) or type(disabled) is not bool):
        raise ValueError("invalid MCP server fields")
    kind = target = None
    if command and "\0" not in command and url is None and transport in (None, "stdio") and not headers:
        kind, target = "stdio", PureWindowsPath(command).name
    if url and command is None and transport in (None, "http", "streamable-http", "streamableHttp") and not (args or env or cwd is not None):
        parsed = urlsplit(url)
        valid_headers = all(HEADER_NAME.fullmatch(key) and key.lower() not in RESERVED
                            and all(ord(char) >= 32 and ord(char) != 127 or char == "\t" for char in value)
                            for key, value in headers.items())
        if (parsed.scheme in ("http", "https") and parsed.hostname and parsed.username is None
                and parsed.password is None and "#" not in url and valid_headers):
            host = f"[{parsed.hostname}]" if ":" in parsed.hostname else parsed.hostname
            port = f":{parsed.port}" if parsed.port is not None else ""
            kind, target = "http", f"{parsed.scheme}://{host}{port}"
    if not disabled and (not kind or not valid_id(name)):
        raise ValueError("invalid enabled server")
    return {"name": name, "transport": kind, "target": target, "enabled": not disabled}


def parse_profile(raw):
    if len(raw) > MAX_PROFILE_BYTES:
        raise ValueError("profile too large")
    data = json.loads(raw.decode("utf-8-sig"))["mcpServers"]
    if not isinstance(data, dict):
        raise ValueError("expected an mcpServers object")
    servers = [server_summary(name, config) for name, config in sorted(data.items())]
    if sum(server["enabled"] for server in servers) > 16:
        raise ValueError("too many enabled servers")
    return servers


def public_profiles(directory):
    try:
        config = json.loads((directory / "apibond.json").read_bytes())
        files = profile_files(config["models"])
    except (OSError, ValueError, KeyError, TypeError):
        return {"state": "unavailable", "profiles": []}
    profiles = []
    for model, filename in files.items():
        servers = []
        try:
            raw = checked_file(directory / filename)
            state = "missing" if raw is None else "defined"
            if raw is not None:
                servers = parse_profile(raw)
        except (OSError, ValueError, KeyError, TypeError):
            state = "invalid"
        profiles.append({"model": model, "file": filename, "state": state, "servers": servers})
    return {"state": "ok", "profiles": profiles}
