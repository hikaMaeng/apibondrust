//! Validation: the original apibond rules, plus the `events` section.

use crate::secret::{Env, secret};
use crate::{AuthScheme, Config, InboundAuth, Result};
use axum::http::{HeaderName, HeaderValue};

/// One event's body may not exceed 16 MiB (B13); this much stays for the head.
const EVENT_ROOM: usize = 15 * 1024 * 1024;

/// Header names a backend's custom headers may not set.
pub fn reserved_header(name: &str) -> bool {
    matches!(
        name,
        "authorization"
            | "x-api-key"
            | "api-key"
            | "proxy-authorization"
            | "host"
            | "content-length"
            | "transfer-encoding"
            | "connection"
            | "keep-alive"
            | "te"
            | "trailer"
            | "upgrade"
            | "proxy-authenticate"
    ) || name.starts_with("x-apibond-")
}

pub fn valid_id(s: &str) -> Result<()> {
    if s.is_empty() || s.len() > 512 || s.chars().any(char::is_control) { Err("IDs must contain 1..512 bytes and no control characters".into()) } else { Ok(()) }
}

impl Config {
    pub fn validate_with(&self, env: &dyn Env) -> Result<()> {
        if self.schema_version != 1 {
            return Err("schema_version must be 1".into());
        }
        if self.runtime.worker_threads == Some(0) || self.runtime.threads() > 512 {
            return Err("runtime.worker_threads must be 1..512 or null".into());
        }
        if let InboundAuth::Keys { key_envs } = &self.inbound_auth {
            if key_envs.is_empty() {
                return Err("inbound_auth.keys requires key_envs".into());
            }
            for name in key_envs {
                secret(env, name)?;
            }
        }
        self.validate_limits()?;
        self.validate_events(env)?;
        if self.backends.is_empty() || self.models.is_empty() {
            return Err("backends and models must not be empty".into());
        }
        self.validate_backends(env)?;
        self.validate_models()
    }

    fn validate_limits(&self) -> Result<()> {
        let l = &self.limits;
        let r = &self.routing;
        let t = &self.transport;
        if l.max_open_requests == 0
            || l.max_open_requests > tokio::sync::Semaphore::MAX_PERMITS
            || l.max_json_bytes == 0
            || l.max_upload_bytes == 0
            || l.buffered_json_budget_bytes > u32::MAX as usize
            || l.max_json_bytes > l.buffered_json_budget_bytes / 2
        {
            return Err("invalid limits: positive values and JSON budget >= 2 * max_json_bytes (<= u32::MAX) required".into());
        }
        if r.max_sessions_per_model <= l.max_open_requests || r.max_state_entries == 0 || r.session_ttl_secs == 0 || r.state_ttl_secs == 0 {
            return Err("invalid routing limits; max_sessions_per_model must exceed max_open_requests".into());
        }
        if t.connect_timeout_ms == 0
            || t.health_timeout_ms == 0
            || t.health_interval_ms == 0
            || t.shutdown_timeout_secs == 0
            || t.header_timeout_ms == Some(0)
            || t.body_idle_timeout_ms == Some(0)
            || t.json_body_idle_timeout_ms == Some(0)
        {
            return Err("timeouts must be positive or null".into());
        }
        Ok(())
    }

    fn validate_events(&self, env: &dyn Env) -> Result<()> {
        let e = &self.events;
        if e.servers.is_empty() || e.servers.iter().any(|s| s.is_empty()) {
            return Err("events.servers must name at least one host:port".into());
        }
        if let Some(name) = &e.token_env {
            secret(env, name)?;
        }
        let sized = |v: usize| v > 0 && v <= EVENT_ROOM;
        if e.call_deadline_ms == 0
            || e.answer_idle_ms == Some(0)
            || e.run_limit_ms == 0
            || e.fragment_backlog == 0
            || e.series_keep_secs == 0
            || e.part_slots == 0
            || e.slots == Some(0)
            || e.max_failures == 0
        {
            return Err("events: deadlines, buffers, slots and max_failures must be positive".into());
        }
        if !sized(e.inline_body_bytes) || !sized(e.part_bytes) || !sized(e.fragment_bytes) || !sized(e.inline_response_bytes) {
            return Err("events: inline_body_bytes, part_bytes, fragment_bytes and inline_response_bytes must be 1..15 MiB".into());
        }
        if e.parts_dir.is_empty() {
            return Err("events.parts_dir must not be empty".into());
        }
        Ok(())
    }

    fn validate_backends(&self, env: &dyn Env) -> Result<()> {
        for (id, b) in &self.backends {
            valid_id(id)?;
            let url = reqwest::Url::parse(&b.base_url).map_err(|_| format!("backend {id}: invalid base_url"))?;
            if !matches!(url.scheme(), "http" | "https")
                || url.host_str().is_none()
                || !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
                || b.capacity == 0
                || b.apis.is_empty()
            {
                return Err(format!("backend {id}: invalid URL/capacity/apis"));
            }
            for path in [&b.health_path, &b.queue_path].into_iter().flatten() {
                if !path.starts_with('/') || path.starts_with("//") || path.contains(['#', '?']) {
                    return Err(format!("backend {id}: probe paths must be origin-relative"));
                }
            }
            match b.auth.scheme {
                AuthScheme::None if b.auth.env.is_some() => return Err(format!("backend {id}: auth none must not specify env")),
                AuthScheme::None => (),
                _ => {
                    let name = b.auth.env.as_deref().ok_or_else(|| format!("backend {id}: auth requires env"))?;
                    HeaderValue::from_str(&secret(env, name)?).map_err(|_| format!("backend {id}: invalid credential header"))?;
                }
            }
            for (name, value) in &b.headers {
                let n = HeaderName::from_bytes(name.as_bytes()).map_err(|_| format!("backend {id}: invalid header name"))?;
                if reserved_header(n.as_str()) {
                    return Err(format!("backend {id}: reserved custom header {name}"));
                }
                HeaderValue::from_str(value).map_err(|_| format!("backend {id}: invalid header value"))?;
            }
        }
        Ok(())
    }

    fn validate_models(&self) -> Result<()> {
        for (&api, alias) in &self.routing.default_models {
            if !self.models.get(alias).is_some_and(|model| model.backends.iter().any(|binding| self.backends.get(&binding.backend).is_some_and(|backend| backend.apis.contains(&api)))) {
                return Err(format!("routing default model {alias} does not serve {api:?}"));
            }
        }
        for (alias, m) in &self.models {
            valid_id(alias)?;
            if m.backends.is_empty() {
                return Err(format!("model {alias}: empty pool"));
            }
            let mut seen = std::collections::HashSet::new();
            for binding in &m.backends {
                if !self.backends.contains_key(&binding.backend) || !seen.insert(&binding.backend) || binding.model.is_empty() || binding.model.len() > 512 {
                    return Err(format!("model {alias}: unknown/duplicate backend or invalid upstream model"));
                }
                if m.allow_raw && binding.model != m.backends[0].model {
                    return Err(format!("model {alias}: raw requires one common upstream model"));
                }
            }
        }
        Ok(())
    }
}
