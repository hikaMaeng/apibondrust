//! One backend: its configuration, live load, health, cooldown and credentials.

use apibond_config::{Api, AuthScheme, BackendConfig};
use axum::http::{HeaderMap, HeaderName, HeaderValue};
use parking_lot::Mutex;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

pub struct Backend {
    pub id: String,
    pub config: BackendConfig,
    /// Calls relayed to it right now (reserved capacity).
    pub active: AtomicUsize,
    /// The queue depth its `queue_path` reported last (0 without one).
    pub queue: AtomicUsize,
    /// Its `health_path` answered success last (true without one).
    pub ready: AtomicBool,
    cooldown: Mutex<Option<Instant>>,
    pub secret: Option<String>,
    pub headers: HeaderMap,
    /// Woken whenever capacity is given back (a waiting call tries again).
    pub(crate) freed: Arc<Notify>,
}

impl Backend {
    pub(crate) fn new(id: String, config: BackendConfig, secret: Option<String>, freed: Arc<Notify>) -> Self {
        let mut headers = HeaderMap::new();
        for (k, v) in &config.headers {
            headers.insert(HeaderName::from_bytes(k.as_bytes()).expect("validated header name"), HeaderValue::from_str(v).expect("validated header value"));
        }
        Backend { id, active: AtomicUsize::new(0), queue: AtomicUsize::new(0), ready: AtomicBool::new(config.health_path.is_none()), cooldown: Mutex::new(None), secret, headers, freed, config }
    }

    pub fn available(&self) -> bool {
        self.ready.load(Ordering::Relaxed) && self.cooldown.lock().is_none_or(|t| t <= Instant::now())
    }

    pub fn failed_connect(&self) {
        *self.cooldown.lock() = Some(Instant::now() + Duration::from_millis(self.config.cooldown_ms));
    }

    pub(crate) fn reserve(self: &Arc<Self>) -> Option<BackendGuard> {
        self.active.fetch_update(Ordering::AcqRel, Ordering::Relaxed, |n| (n < self.config.capacity).then_some(n + 1)).ok().map(|_| BackendGuard(self.clone()))
    }

    pub fn url(&self, path_query: &str) -> String {
        format!("{}{}", self.config.base_url.trim_end_matches('/'), path_query.strip_prefix("/v1").unwrap_or(path_query))
    }

    pub fn auth_headers(&self, api: Api, headers: &mut HeaderMap) {
        if let Some(secret) = &self.secret {
            let scheme = match self.config.auth.scheme {
                AuthScheme::Auto if api == Api::Anthropic => AuthScheme::XApiKey,
                AuthScheme::Auto => AuthScheme::Bearer,
                s => s,
            };
            let (name, value) = if scheme == AuthScheme::XApiKey { ("x-api-key", secret.clone()) } else { ("authorization", format!("Bearer {secret}")) };
            let mut value = HeaderValue::from_str(&value).expect("credential validated");
            value.set_sensitive(true);
            headers.insert(HeaderName::from_static(name), value);
        }
        for (name, value) in &self.headers {
            headers.insert(name.clone(), value.clone());
        }
    }
}

/// One reserved unit of a backend's capacity; given back on drop.
pub struct BackendGuard(Arc<Backend>);

impl Drop for BackendGuard {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::AcqRel);
        self.0.freed.notify_waiters();
    }
}
