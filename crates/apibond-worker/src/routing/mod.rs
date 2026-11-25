//! Routing at the moment a call is started (the original `routing.rs`).
//!
//! The worker owns the session table and the state-ownership table: a call
//! is routed when the worker starts it, never earlier. Capacity is reserved
//! per backend; the worker's window over the event servers is the sum of the
//! capacities, so when every backend is full the calls wait **in the event
//! server** (no window left), not in apibond.
//!
//! State (key, scope, lifetime, bound, cleared by):
//!
//! | state | key | scope | lifetime | bound | cleared by |
//! | --- | --- | --- | --- | --- | --- |
//! | session table | (scope, session id) → backend, last use, active calls | per model pool | first routed call ~ TTL after the last call ends, or LRU eviction of an inactive entry | `max_sessions_per_model` | [`Routing::select`] (lazy TTL), LRU |
//! | session counts | backend → sessions pinned to it | per model pool | with the table | backends | the table's removals |
//! | state owners | (scope, provider, id) → model, backend, last use, ambiguous | worker | observed creation ~ `state_ttl_secs` idle | `max_state_entries` (LRU) | [`Routing::owner`] (lazy TTL), LRU |
//! | reserved capacity | backend → active calls | worker | selection ~ the relay ends ([`BackendGuard`] drop) | `capacity` per backend | the guard |

mod backend;
mod select;

pub use backend::{Backend, BackendGuard};
pub use select::{Route, RouteError, Selected, Selection};

use apibond_config::{Config, Env, Result, secret};
use lru::LruCache;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    num::NonZeroUsize,
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};
use tokio::sync::Notify;

pub type Scope = [u8; 32];
type SessionKey = (Scope, String);
type HandleKey = (Scope, String, String);

pub struct Binding {
    pub backend: usize,
    pub model: String,
}

pub struct Pool {
    pub alias: String,
    pub allow_raw: bool,
    pub bindings: Vec<Binding>,
    sessions: Mutex<Sessions>,
}

struct Sessions {
    entries: LruCache<SessionKey, Session>,
    counts: HashMap<usize, usize>,
    cursor: usize,
}

impl Sessions {
    fn new(capacity: usize) -> Self {
        Self { entries: LruCache::new(NonZeroUsize::new(capacity).expect("validated capacity")), counts: HashMap::new(), cursor: 0 }
    }

    fn remove(&mut self, key: &SessionKey) {
        if let Some(s) = self.entries.pop(key)
            && let Some(n) = self.counts.get_mut(&s.backend)
        {
            *n = n.saturating_sub(1);
        }
    }
}

struct Session {
    backend: usize,
    last: Instant,
    active: usize,
}

#[derive(Clone)]
pub struct Owner {
    pub alias: String,
    pub backend: usize,
    last: Instant,
    ambiguous: bool,
}

pub struct Routing {
    pub config: Config,
    pub backends: Vec<Arc<Backend>>,
    pub pools: BTreeMap<String, Arc<Pool>>,
    states: Mutex<LruCache<HandleKey, Owner>>,
    /// Woken when any backend gives capacity back.
    freed: Arc<Notify>,
}

impl Routing {
    pub fn new(config: Config, env: &dyn Env) -> Result<Arc<Self>> {
        config.validate_with(env)?;
        let freed = Arc::new(Notify::new());
        let mut backends = Vec::new();
        let mut indices = HashMap::new();
        for (id, b) in &config.backends {
            indices.insert(id.clone(), backends.len());
            let secret = b.auth.env.as_deref().map(|name| secret(env, name)).transpose()?;
            backends.push(Arc::new(Backend::new(id.clone(), b.clone(), secret, freed.clone())));
        }
        let pools = config
            .models
            .iter()
            .map(|(alias, m)| {
                let bindings = m.backends.iter().map(|b| Binding { backend: indices[&b.backend], model: b.model.clone() }).collect();
                (alias.clone(), Arc::new(Pool { alias: alias.clone(), allow_raw: m.allow_raw, bindings, sessions: Mutex::new(Sessions::new(config.routing.max_sessions_per_model)) }))
            })
            .collect();
        let states = Mutex::new(LruCache::new(NonZeroUsize::new(config.routing.max_state_entries).expect("validated")));
        Ok(Arc::new(Self { config, backends, pools, states, freed }))
    }

    /// Wakes the calls waiting for capacity (a backend became eligible again).
    pub fn capacity_changed(&self) {
        self.freed.notify_waiters();
    }

    /// The sum of the backends' capacities: the worker's call window.
    pub fn capacity(&self) -> usize {
        self.backends.iter().map(|b| b.config.capacity).sum()
    }

    pub fn owner(&self, scope: Scope, provider: &str, id: &str) -> Option<Owner> {
        let mut states = self.states.lock();
        let key = (scope, provider.to_string(), id.to_string());
        let entry = states.get_mut(&key)?;
        if entry.last.elapsed() > Duration::from_secs(self.config.routing.state_ttl_secs) {
            states.pop(&key);
            return None;
        }
        entry.last = Instant::now();
        if entry.ambiguous {
            return None;
        }
        Some(entry.clone())
    }

    pub fn remember(&self, scope: Scope, provider: &str, id: String, alias: &str, backend: usize) {
        let mut states = self.states.lock();
        let key = (scope, provider.to_string(), id);
        if let Some(existing) = states.get_mut(&key) {
            existing.ambiguous |= existing.backend != backend;
            existing.last = Instant::now();
            return;
        }
        states.put(key, Owner { alias: alias.to_string(), backend, last: Instant::now(), ambiguous: false });
    }

    pub fn status(&self) -> Value {
        json!({
            "backends": self.backends.iter().map(|b| json!({"id": b.id, "available": b.available(), "active": b.active.load(Ordering::Relaxed), "queued": b.queue.load(Ordering::Relaxed), "capacity": b.config.capacity})).collect::<Vec<_>>(),
            "models": self.pools.iter().map(|(id, p)| (id, p.sessions.lock().entries.len())).collect::<BTreeMap<_, _>>(),
            "state_entries": self.states.lock().len(),
        })
    }

    /// Drops sessions idle past their TTL (maintenance) and owners idle past theirs.
    pub fn sweep(&self) {
        let session_ttl = Duration::from_secs(self.config.routing.session_ttl_secs);
        for pool in self.pools.values() {
            let mut sessions = pool.sessions.lock();
            let expired = sessions.entries.iter().filter(|(_, s)| s.active == 0 && s.last.elapsed() >= session_ttl).map(|(k, _)| k.clone()).collect::<Vec<_>>();
            for key in expired {
                sessions.remove(&key);
            }
        }
        let state_ttl = Duration::from_secs(self.config.routing.state_ttl_secs);
        let mut states = self.states.lock();
        while states.peek_lru().is_some_and(|(_, s)| s.last.elapsed() >= state_ttl) {
            states.pop_lru();
        }
    }
}

#[cfg(test)]
mod tests;
