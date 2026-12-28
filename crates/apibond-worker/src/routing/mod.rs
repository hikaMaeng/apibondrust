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
mod reload;
mod select;

pub use backend::{Backend, BackendGuard};
pub use reload::{ReloadError, ReloadResult, RoutingTable};
pub use select::{Route, RouteError, Selected, Selection};

use apibond_config::{Api, Capability, Config, Env, Result, secret};
use lru::LruCache;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    num::NonZeroUsize,
    sync::{
        Arc, Weak,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::Notify;

pub type Scope = [u8; 32];
type SessionKey = (Scope, String);
type HandleKey = (Scope, String, String);

fn next_identity() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub struct Binding {
    pub backend: usize,
    pub model: String,
    priority: i64,
    pub capabilities: Option<Vec<Capability>>,
    identity: u64,
}

pub struct Pool {
    pub alias: String,
    pub allow_raw: bool,
    pub bindings: Vec<Binding>,
    prioritized: bool,
    sessions: Arc<Mutex<Sessions>>,
}

struct Sessions {
    entries: LruCache<SessionKey, Session>,
    counts: HashMap<u64, usize>,
    cursor: usize,
}

impl Sessions {
    fn new(capacity: usize) -> Self {
        Self { entries: LruCache::new(NonZeroUsize::new(capacity).expect("validated capacity")), counts: HashMap::new(), cursor: 0 }
    }

    fn remove(&mut self, key: &SessionKey) {
        if let Some(s) = self.entries.pop(key)
            && let std::collections::hash_map::Entry::Occupied(mut entry) = self.counts.entry(s.binding)
        {
            if *entry.get() == 1 {
                entry.remove();
            } else {
                *entry.get_mut() -= 1;
            }
        }
    }
}

struct Session {
    binding: u64,
    last: Instant,
    active: usize,
    provisional: bool,
}

struct AutoSession {
    alias: String,
    last: Instant,
    active: usize,
}

#[derive(Clone)]
pub struct Owner {
    pub alias: String,
    backend: u64,
    binding: u64,
    last: Instant,
    ambiguous: bool,
}

pub struct Routing {
    pub config: Config,
    pub backends: Vec<Arc<Backend>>,
    pub pools: BTreeMap<String, Arc<Pool>>,
    shared: Arc<Shared>,
}

type BackendLoads = HashMap<(String, String), Weak<AtomicUsize>>;

struct Shared {
    states: Mutex<LruCache<HandleKey, Owner>>,
    auto_sessions: Option<Mutex<LruCache<SessionKey, AutoSession>>>,
    loads: Mutex<BackendLoads>,
    /// Woken when any backend gives capacity back.
    freed: Arc<Notify>,
}

impl Routing {
    pub fn new(config: Config, env: &dyn Env) -> Result<Arc<Self>> {
        config.validate_with(env)?;
        Self::build(config, env, None)
    }

    fn build(config: Config, env: &dyn Env, previous: Option<&Self>) -> Result<Arc<Self>> {
        let shared = previous.map_or_else(
            || {
                Arc::new(Shared {
                    states: Mutex::new(LruCache::new(NonZeroUsize::new(config.routing.max_state_entries).expect("validated"))),
                    auto_sessions: config.routing.auto.as_ref().map(|_| Mutex::new(LruCache::new(NonZeroUsize::new(config.routing.max_sessions_per_model).expect("validated")))),
                    loads: Mutex::new(HashMap::new()),
                    freed: Arc::new(Notify::new()),
                })
            },
            |old| old.shared.clone(),
        );
        let mut backends = Vec::new();
        let mut indices = HashMap::new();
        let old_backends: HashMap<_, _> = previous.into_iter().flat_map(|old| &old.backends).map(|backend| (backend.id.as_str(), backend)).collect();
        let mut loads = shared.loads.lock();
        loads.retain(|_, load| load.strong_count() > 0);
        for (id, b) in &config.backends {
            indices.insert(id.clone(), backends.len());
            let secret = b.auth.env.as_deref().map(|name| secret(env, name)).transpose()?;
            let old = old_backends.get(id.as_str()).copied();
            if let Some(old) = old.filter(|old| old.config == *b && old.secret == secret) {
                backends.push(old.clone());
                continue;
            }
            let load = loads.entry((id.clone(), b.base_url.trim_end_matches('/').to_owned())).or_default();
            let active = load.upgrade().unwrap_or_else(|| {
                let active = Arc::new(AtomicUsize::new(0));
                *load = Arc::downgrade(&active);
                active
            });
            backends.push(Arc::new(Backend::new(id.clone(), b.clone(), secret, shared.freed.clone(), active, old.map(Arc::as_ref))));
        }
        drop(loads);
        let pools = config
            .models
            .iter()
            .map(|(alias, m)| {
                let old_pool = previous.and_then(|old| old.pools.get(alias));
                let bindings = m
                    .backends
                    .iter()
                    .map(|b| {
                        let backend = indices[&b.backend];
                        let identity = previous
                            .zip(old_pool)
                            .and_then(|(old, pool)| pool.bindings.iter().find(|binding| binding.model == b.model && old.backends[binding.backend].identity == backends[backend].identity))
                            .map_or_else(next_identity, |binding| binding.identity);
                        Binding { backend, model: b.model.clone(), priority: b.priority.unwrap_or_default(), capabilities: b.capabilities.clone(), identity }
                    })
                    .collect();
                let sessions = old_pool.map_or_else(|| Arc::new(Mutex::new(Sessions::new(config.routing.max_sessions_per_model))), |pool| pool.sessions.clone());
                let prioritized = m.backends.iter().any(|b| b.priority.is_some());
                (alias.clone(), Arc::new(Pool { alias: alias.clone(), allow_raw: m.allow_raw, bindings, prioritized, sessions }))
            })
            .collect();
        Ok(Arc::new(Self { config, backends, pools, shared }))
    }

    /// Wakes the calls waiting for capacity (a backend became eligible again).
    pub fn capacity_changed(&self) {
        self.shared.freed.notify_waiters();
    }

    /// The sum of the backends' capacities: the worker's call window.
    pub fn capacity(&self) -> usize {
        self.backends.iter().map(|b| b.config.capacity).sum()
    }

    pub fn default_alias(&self, api: Api, scope: Scope, session: Option<&str>, backend: Option<&str>, capabilities: &[Capability]) -> Option<&str> {
        let supported = |pool: &Pool| {
            pool.bindings.iter().any(|binding| {
                let candidate = &self.backends[binding.backend];
                candidate.config.apis.contains(&api)
                    && backend.is_none_or(|id| candidate.id == id)
                    && binding.capabilities.as_ref().is_none_or(|supported| capabilities.iter().all(|capability| supported.contains(capability)))
            })
        };
        if let Some(session) = session {
            let key = (scope, session.to_string());
            if let Some(pool) = self.pools.values().find(|pool| supported(pool) && pool.sessions.lock().entries.peek(&key).is_some_and(|s| !s.provisional)) {
                return Some(&pool.alias);
            }
        }
        if let Some(alias) = self.config.routing.default_models.get(&api)
            && self.pools.get(alias).is_some_and(|pool| supported(pool))
        {
            return Some(alias);
        }
        self.pools.values().find(|pool| supported(pool)).map(|pool| pool.alias.as_str())
    }

    pub fn single_backend(&self, api: Api) -> bool {
        self.backends.iter().filter(|backend| backend.config.apis.contains(&api)).take(2).count() == 1
    }

    pub fn owner(&self, scope: Scope, provider: &str, id: &str) -> Option<Owner> {
        let mut states = self.shared.states.lock();
        let key = (scope, provider.to_string(), id.to_string());
        let entry = states.get_mut(&key)?;
        if entry.last.elapsed() > Duration::from_secs(self.config.routing.state_ttl_secs) {
            states.pop(&key);
            return None;
        }
        entry.last = Instant::now();
        if entry.ambiguous && self.owner_index(entry).is_some() {
            return None;
        }
        Some(entry.clone())
    }

    pub(crate) fn owner_index(&self, owner: &Owner) -> Option<usize> {
        self.pools.get(&owner.alias)?.bindings.iter().find(|binding| binding.identity == owner.binding).map(|binding| binding.backend)
    }

    pub fn remember(&self, scope: Scope, provider: &str, id: String, alias: &str, backend: usize) {
        let binding = self.pools[alias].bindings.iter().find(|binding| binding.backend == backend).expect("selected backend belongs to the pool").identity;
        let backend = self.backends[backend].identity;
        let mut states = self.shared.states.lock();
        let key = (scope, provider.to_string(), id);
        if let Some(existing) = states.get_mut(&key) {
            existing.ambiguous |= existing.backend != backend || (existing.alias == alias && existing.binding != binding);
            existing.last = Instant::now();
            return;
        }
        states.put(key, Owner { alias: alias.to_string(), backend, binding, last: Instant::now(), ambiguous: false });
    }

    pub fn status(&self) -> Value {
        json!({
            "backends": self.backends.iter().map(|b| json!({"id": b.id, "available": b.available(), "active": b.active.load(Ordering::Relaxed), "queued": b.queue.load(Ordering::Relaxed), "capacity": b.config.capacity})).collect::<Vec<_>>(),
            "models": self.pools.iter().map(|(id, p)| (id, p.sessions.lock().entries.len())).collect::<BTreeMap<_, _>>(),
            "state_entries": self.shared.states.lock().len(),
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
        let mut states = self.shared.states.lock();
        while states.peek_lru().is_some_and(|(_, s)| s.last.elapsed() >= state_ttl) {
            states.pop_lru();
        }
    }
}

#[cfg(test)]
mod tests;
