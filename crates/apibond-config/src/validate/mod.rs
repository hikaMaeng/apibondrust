//! Validation: the original apibond rules, plus the `events` section.

use crate::secret::{Env, secret};
use crate::{AUTO_MODEL, Api, AuthScheme, AutoMode, Config, InboundAuth, LmStudio, Result};
use axum::http::{HeaderName, HeaderValue};

/// One event's body may not exceed 16 MiB (B13); this much stays for the head.
const EVENT_ROOM: usize = 15 * 1024 * 1024;

/// Header names a backend's custom headers may not set.
pub fn reserved_header(name: &str) -> bool {
    matches!(
        name,
        "authorization"
            | "x-modu-token"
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

fn validate_lm_studio(lm: &LmStudio, env: &dyn Env, used: bool) -> Result<()> {
    let url = reqwest::Url::parse(&lm.base_url).map_err(|_| "LM Studio base_url must be an HTTP(S) origin")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("LM Studio base_url must be an HTTP(S) origin".into());
    }
    valid_id(&lm.model)?;
    if lm.timeout_ms == 0 || !(1..=tokio::sync::Semaphore::MAX_PERMITS).contains(&lm.max_in_flight) || !(1..=256 * 1024).contains(&lm.max_input_bytes) {
        return Err("LM Studio requires positive timeout and concurrency, and an input limit of 1..256 KiB".into());
    }
    if used && let Some(name) = &lm.token_env {
        HeaderValue::from_str(&format!("Bearer {}", secret(env, name)?)).map_err(|_| "invalid LM Studio API token")?;
    }
    Ok(())
}

impl Config {
    pub fn validate_with(&self, env: &dyn Env) -> Result<()> {
        if self.schema_version != 1 {
            return Err("schema_version must be 1".into());
        }
        if self.runtime.worker_threads == Some(0) || self.runtime.threads() > 512 {
            return Err("runtime.worker_threads must be 1..512 or null".into());
        }
        if let Some(ingress) = self.runtime.signed_ingress {
            let address = ingress.listen;
            if address.port() == 0
                || address.port() == self.listen.port()
                || address.ip().is_unspecified()
                || address.ip().is_multicast()
                || ingress.proxy_ip.is_unspecified()
                || ingress.proxy_ip.is_multicast()
            {
                return Err("runtime.signed_ingress requires a dedicated port and specific listener and proxy IPs".into());
            }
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
        self.validate_models()?;
        if let Some(lm) = &self.decisions {
            validate_lm_studio(lm, env, true)?;
        }
        self.validate_auto(env)
    }

    fn validate_auto(&self, env: &dyn Env) -> Result<()> {
        let Some(auto) = &self.routing.auto else { return Ok(()) };
        if self.models.contains_key(AUTO_MODEL) || auto.baseline_model == auto.economy_model {
            return Err("routing.auto requires a free `auto` alias and two distinct model aliases".into());
        }
        for alias in [&auto.baseline_model, &auto.economy_model] {
            if !self.models.get(alias).is_some_and(|model| model.backends.iter().any(|binding| self.backends[&binding.backend].apis.contains(&Api::Openai))) {
                return Err("routing.auto candidates must be configured OpenAI model aliases".into());
            }
        }
        if !(1..=10000).contains(&auto.economy_threshold_bps) {
            return Err("routing.auto requires a threshold of 1..10000 bps".into());
        }
        let lm = self.auto_lm_studio().ok_or("routing.auto requires lm_studio or a top-level decisions configuration")?;
        validate_lm_studio(lm, env, auto.mode != AutoMode::Off)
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
        if e.pool_idle_secs == 0 {
            return Err("events.pool_idle_secs must be positive".into());
        }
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
                AuthScheme::ModuToken if b.apis != [Api::Openai] || url.host_str() != Some("127.0.0.1") || url.path().trim_end_matches('/') != "/cluster/v1" => {
                    return Err(format!("backend {id}: modu_token requires a loopback OpenAI /cluster/v1 backend"));
                }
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
                if !self.backends.contains_key(&binding.backend) || !seen.insert(&binding.backend) || valid_id(&binding.model).is_err() {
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
