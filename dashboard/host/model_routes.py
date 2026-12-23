"""Project the worker's verified routing snapshot into dashboard fields."""

import json
from hashlib import sha256

from mesh_checks import MESH_OPTIONS


def verified_config(path, expected):
    if not isinstance(expected, str):
        return None
    try:
        raw = path.read_bytes()
        if sha256(raw).hexdigest() != expected:
            return None
        config = json.loads(raw)
        return config if isinstance(config, dict) else None
    except (OSError, ValueError):
        return None


def model_specs(path, expected):
    config = verified_config(path, expected)
    if config is None:
        return None
    try:
        specs = {
            alias: {
                "apis": sorted({api for binding in model["backends"]
                                for api in config["backends"][binding["backend"]]["apis"]}),
                "bindings": [
                    {"backend": binding["backend"], "model": binding["model"],
                     "priority": binding.get("priority") or 0}
                    for binding in sorted(model["backends"], key=lambda row: row.get("priority") or 0)
                ],
            }
            for alias, model in config["models"].items()
        }
        auto = config.get("routing", {}).get("auto")
        decision = config.get("decisions")
        classifier = (auto.get("lm_studio") or decision or {}).get("model") if isinstance(auto, dict) else None
        features = {
            "auto": {"mode": auto.get("mode"), "baseline": auto.get("baseline_model"), "economy": auto.get("economy_model"),
                     "classifier": classifier} if isinstance(auto, dict) else None,
            "decisions": {"model": decision.get("model")} if isinstance(decision, dict) else None,
        }
        return specs, features
    except (OSError, ValueError, KeyError, TypeError, AttributeError):
        return None


def model_routes(status, snapshot):
    aliases = status.get("models")
    if not isinstance(aliases, dict):
        return {"state": "unavailable", "models": []}
    specs, features = snapshot if snapshot is not None else (None, None)
    rows = status.get("backends")
    backends = {
        row["id"]: row for row in rows if isinstance(row, dict) and isinstance(row.get("id"), str)
    } if isinstance(rows, list) else {}
    models = []
    for alias in sorted(aliases):
        spec = specs.get(alias) if specs is not None else None
        bindings = None
        if spec is not None:
            bindings = []
            for binding in spec["bindings"]:
                row = backends.get(binding["backend"], {})
                available = row.get("available")
                bindings.append({**binding, "available": available if type(available) is bool else None})
        apis = spec["apis"] if spec else []
        if alias in MESH_OPTIONS and "openai" in apis:
            apis = ["mesh"]
        models.append({"id": alias, "apis": apis, "bindings": bindings})
    state = "verified" if specs is not None and all(model["bindings"] is not None for model in models) else "unverified"
    return {"state": state, "models": models, **({"features": features} if features else {})}
