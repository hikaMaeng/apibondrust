"""Compare upstream model inventories with the verified APIBond mappings."""

from concurrent.futures import ThreadPoolExecutor
from urllib.parse import urlsplit


def origin(raw):
    if not isinstance(raw, str):
        return None
    try:
        url = urlsplit(raw)
        if (url.scheme not in ("http", "https") or not url.hostname
                or url.username is not None or url.password is not None):
            return None
        host = f"[{url.hostname}]" if ":" in url.hostname else url.hostname
        default_port = 443 if url.scheme == "https" else 80
        suffix = f":{url.port}" if url.port is not None and url.port != default_port else ""
        return f"{url.scheme}://{host}{suffix}"
    except ValueError:
        return None


def target(config):
    if isinstance(config, dict):
        host = origin(config.get("base_url"))
        model = config.get("model")
        if host and isinstance(model, str) and model:
            return host, model
    return None


def decision_models(catalog, host):
    rows = {}
    for entry in catalog:
        if not isinstance(entry, dict) or entry.get("type") != "decision":
            continue
        key = entry.get("key")
        if not isinstance(key, str) or not key:
            continue
        instances = entry.get("loaded_instances")
        ids = {row["id"] for row in instances if isinstance(row, dict) and isinstance(row.get("id"), str)
               and row["id"]} if isinstance(instances, list) else set()
        state = "loaded" if ids else "unloaded" if instances == [] else "unknown"
        for model in ids or {key}:
            row = {"model": model, "source": host, "load": state,
                   "direct": False, "automatic": False}
            rows[model] = (key, row)
    return rows


def inventory(config, catalog_at):
    if config is None:
        return {"state": "unverified", "models": [], "sources": []}
    decision = config.get("decisions")
    auto = (config.get("routing") or {}).get("auto")
    direct = target(decision)
    automatic = target(auto.get("lm_studio") or decision) if isinstance(auto, dict) else None
    hosts = {origin(backend.get("base_url")) for backend in (config.get("backends") or {}).values()}
    hosts = {host for host in hosts if host} | {item[0] for item in (direct, automatic) if item}
    if not hosts:
        return {"state": "verified", "models": [], "sources": []}
    ordered = sorted(hosts)
    with ThreadPoolExecutor(max_workers=min(len(ordered), 8)) as pool:
        catalogs = list(pool.map(catalog_at, ordered))
    sources = []
    models = []
    for host, catalog in zip(ordered, catalogs):
        sources.append({"source": host, "available": catalog is not None})
        rows = decision_models(catalog or [], host)
        for flag, mapping in (("direct", direct), ("automatic", automatic)):
            if not mapping or mapping[0] != host:
                continue
            model = mapping[1]
            exact = rows.get(model)
            matches = [exact] if exact else [(key, row) for key, row in rows.values() if key == model]
            if not matches:
                row = {"model": model, "source": host, "load": "unknown", "direct": False, "automatic": False}
                rows[model] = model, row
                matches = [rows[model]]
            for _, row in matches:
                row[flag] = True
        models.extend(row for _, row in rows.values())
    models.sort(key=lambda row: (row["load"] != "loaded", row["model"], row["source"]))
    return {"state": "verified", "models": models, "sources": sources}
