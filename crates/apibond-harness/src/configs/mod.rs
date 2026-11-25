//! The configuration files the harness writes for the real programs.

use serde_json::{Value, json};
use std::path::Path;

pub const TOKEN: &str = "apibond-harness-token";
pub const TOKEN_ENV: &str = "APIBOND_EVENTS_TOKEN";

/// One `ruvent-server`: a journal (calls and parts survive a restart), one
/// service credential for both apibond programs.
pub fn event_server(listen: &str, data: &Path) -> Value {
    json!({
        "listen": listen,
        "journal": data.join("journal").to_string_lossy(),
        "durability": "scheduled",
        "credentials": [{
            "name": "apibond",
            "token": TOKEN,
            "methods": ["register_claimable", "register_dispatch", "claim", "complete", "subscribe", "unsubscribe"],
            "channels": ["apibond.*", "reply.*"]
        }],
        "channels": {
            "default": { "isolate_after": 5 },
            "rules": [ { "pattern": "apibond.cancel", "volatile": true } ]
        }
    })
}

/// The apibond file for gateway and worker over `servers`.
pub fn apibond(listen: &str, servers: &[String], backends: Value, models: Value, parts: &Path, threads: usize) -> Value {
    json!({
        "schema_version": 1,
        "listen": listen,
        "inbound_auth": { "mode": "none" },
        "runtime": { "worker_threads": threads },
        "limits": { "max_open_requests": 1024, "max_json_bytes": 67108864u64, "buffered_json_budget_bytes": 3221225472u64, "max_upload_bytes": 536870912u64 },
        "events": { "servers": servers, "token_env": TOKEN_ENV, "parts_dir": parts.to_string_lossy() },
        "backends": backends,
        "models": models
    })
}

pub fn write(path: &Path, value: &Value) {
    std::fs::write(path, serde_json::to_vec_pretty(value).expect("json")).expect("write config");
}
