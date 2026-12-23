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
    /// Whether the latest scheduled probe found the backend ready.
    pub ready: Arc<AtomicBool>,
    circuit: Arc<Mutex<Circuit>>,
    pub secret: Option<String>,
    pub headers: HeaderMap,
    /// Woken whenever capacity is given back (a waiting call tries again).
    pub(crate) freed: Arc<Notify>,
}

enum Circuit {
    Ready,
    Cooling(Instant),
    TrialAvailable,
    Trial(u64),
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
        let same_health = same_probe.filter(|old| old.config.health_path == config.health_path);
        let ready = same_health.map_or_else(|| Arc::new(AtomicBool::new(config.health_path.is_none())), |old| old.ready.clone());
        let circuit = same_health.map_or_else(|| Arc::new(Mutex::new(Circuit::Ready)), |old| old.circuit.clone());
        let identity = same_target.map_or_else(super::next_identity, |old| old.identity);
        Backend { id, identity, config, active, queue, ready, circuit, secret, headers, freed }
    }

    pub fn available(&self) -> bool {
        self.ready.load(Ordering::Relaxed) && matches!(*self.circuit.lock(), Circuit::Ready | Circuit::TrialAvailable)
    }

    pub(crate) fn record_probe(&self, ready: bool, started: Instant) {
        let mut circuit = self.circuit.lock();
        let was_ready = self.ready.swap(ready, Ordering::Relaxed);
        let can_retry = ready && matches!(*circuit, Circuit::Cooling(until) if started >= until);
        if can_retry {
            *circuit = Circuit::TrialAvailable;
        }
        if ready && (!was_ready || can_retry) {
            self.freed.notify_waiters();
        }
    }

    pub(crate) fn reserve(self: &Arc<Self>) -> Option<BackendGuard> {
        self.reserve_with_limit(self.config.capacity)
    }

    pub(crate) fn reserve_speech_control(self: &Arc<Self>) -> Option<BackendGuard> {
        self.reserve_with_limit(self.config.capacity.saturating_add(crate::service::SPEECH_CONTROL_SLOTS as usize))
    }

    fn reserve_with_limit(self: &Arc<Self>, limit: usize) -> Option<BackendGuard> {
        let mut circuit = self.circuit.lock();
        if !self.ready.load(Ordering::Relaxed) || !matches!(*circuit, Circuit::Ready | Circuit::TrialAvailable) {
            return None;
        }
        self.active.fetch_update(Ordering::AcqRel, Ordering::Relaxed, |n| (n < limit).then(|| n + 1)).ok()?;
        let trial = if matches!(*circuit, Circuit::TrialAvailable) {
            let id = super::next_identity();
            *circuit = Circuit::Trial(id);
            Some(id)
        } else {
            None
        };
        Some(BackendGuard { backend: self.clone(), trial })
    }

    pub fn url(&self, path_query: &str) -> String {
        format!("{}{}", self.config.base_url.trim_end_matches('/'), path_query.strip_prefix("/v1").unwrap_or(path_query))
    }

    pub fn auth_headers(&self, api: Api, headers: &mut HeaderMap) {
        if let Some(secret) = &self.secret
            && self.config.auth.scheme != AuthScheme::ModuToken
        {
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
pub struct BackendGuard {
    backend: Arc<Backend>,
    trial: Option<u64>,
}

impl BackendGuard {
    pub(crate) fn observe_status(&self, status: reqwest::StatusCode) {
        if matches!(status.as_u16(), 500 | 502 | 503 | 504) {
            self.failed();
        }
    }

    pub(crate) fn failed(&self) {
        let now = Instant::now();
        let retry_at = now.checked_add(Duration::from_millis(self.backend.config.cooldown_ms)).unwrap_or(now);
        *self.backend.circuit.lock() = Circuit::Cooling(retry_at);
    }

    pub(crate) fn succeeded(&self) {
        if let Some(trial) = self.trial {
            let mut circuit = self.backend.circuit.lock();
            if matches!(*circuit, Circuit::Trial(id) if id == trial) {
                *circuit = Circuit::Ready;
            }
        }
    }
}

impl Drop for BackendGuard {
    fn drop(&mut self) {
        if let Some(trial) = self.trial {
            let mut circuit = self.backend.circuit.lock();
            if matches!(*circuit, Circuit::Trial(id) if id == trial) {
                *circuit = Circuit::TrialAvailable;
            }
        }
        self.backend.active.fetch_sub(1, Ordering::AcqRel);
        self.backend.freed.notify_waiters();
    }
}
