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
    pub(super) identity: u64,
    pub config: BackendConfig,
    /// Calls relayed to it right now (reserved capacity).
    pub active: Arc<AtomicUsize>,
    /// The queue depth its `queue_path` reported last (0 without one).
    pub queue: Arc<AtomicUsize>,
    /// Its `health_path` answered success last (true without one).
    pub ready: Arc<AtomicBool>,
    cooldown: Arc<Mutex<Option<Instant>>>,
    pub secret: Option<String>,
    pub headers: HeaderMap,
    /// Woken whenever capacity is given back (a waiting call tries again).
    pub(crate) freed: Arc<Notify>,
}

impl Backend {
    pub(super) fn new(id: String, config: BackendConfig, secret: Option<String>, freed: Arc<Notify>, active: Arc<AtomicUsize>, previous: Option<&Backend>) -> Self {
        let mut headers = HeaderMap::new();
        for (k, v) in &config.headers {
            headers.insert(HeaderName::from_bytes(k.as_bytes()).expect("validated header name"), HeaderValue::from_str(v).expect("validated header value"));
        }
        let same_target = previous.filter(|old| {
            old.config.base_url.trim_end_matches('/') == config.base_url.trim_end_matches('/') && old.config.auth.scheme == config.auth.scheme && old.secret == secret && old.headers == headers
        });
        let same_probe = same_target.filter(|old| old.config.apis.first() == config.apis.first());
        let queue = same_probe.filter(|old| old.config.queue_path == config.queue_path).map_or_else(|| Arc::new(AtomicUsize::new(0)), |old| old.queue.clone());
        let ready = same_probe.filter(|old| old.config.health_path == config.health_path).map_or_else(|| Arc::new(AtomicBool::new(config.health_path.is_none())), |old| old.ready.clone());
        let cooldown = same_target.map_or_else(|| Arc::new(Mutex::new(None)), |old| old.cooldown.clone());
        let identity = same_target.map_or_else(super::next_identity, |old| old.identity);
        Backend { id, identity, config, active, queue, ready, cooldown, secret, headers, freed }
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
