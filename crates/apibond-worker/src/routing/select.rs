//! Choosing a backend for one call: pins, owners, explicit choice, priority and load.
//!
//! The rules are the original apibond's, with one change the event model
//! brings (concept §5): when the chosen backend is merely **full**, the call
//! does not fail with 503. [`Routing::select_wait`] waits for capacity to be
//! given back (an event, not a timer) until the call's deadline.

use super::{AutoSession, BackendGuard, Owner, Pool, Routing, Scope, Session, SessionKey, Shared};
use apibond_config::{Api, AutoMode, Capability};
use apibond_wire::BatchModel;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteError {
    pub status: u16,
    pub message: String,
}

impl RouteError {
    pub fn new(status: u16, msg: impl Into<String>) -> Self {
        Self { status, message: msg.into() }
    }
}

pub struct Selection {
    pub backend: Arc<super::Backend>,
    pub backend_index: usize,
    pub upstream_model: String,
    pub(crate) capacity: BackendGuard,
    session: Option<(Arc<Pool>, SessionKey, u64)>,
    provisional: bool,
    auto_session: Option<(Arc<Shared>, SessionKey)>,
}

impl Selection {
    pub(crate) fn confirm_session(&self) {
        if let Some((pool, key, binding)) = &self.session
            && let Some(entry) = pool.sessions.lock().entries.get_mut(key)
            && entry.binding == *binding
        {
            entry.provisional = false;
            entry.last = Instant::now();
        }
    }
}

impl Drop for Selection {
    fn drop(&mut self) {
        if let Some((pool, key, binding)) = &self.session {
            let mut sessions = pool.sessions.lock();
            let entry = if self.provisional { sessions.entries.peek_mut(key) } else { sessions.entries.get_mut(key) };
            if let Some(entry) = entry
                && entry.binding == *binding
            {
                entry.active = entry.active.saturating_sub(1);
                if !self.provisional {
                    entry.last = Instant::now();
                }
                if entry.active == 0 && entry.provisional {
                    sessions.remove(key);
                }
            }
        }
        if let Some((shared, key)) = &self.auto_session
            && let Some(entry) = shared.auto_sessions.as_ref().expect("enabled auto session store").lock().get_mut(key)
        {
            entry.active -= 1;
            entry.last = Instant::now();
        }
    }
}

pub struct Route<'a> {
    pub alias: &'a str,
    pub api: Api,
    pub scope: Scope,
    pub session: Option<&'a str>,
    pub explicit: Option<&'a str>,
    pub owners: Vec<Owner>,
    pub needs_pin: bool,
    pub speech_control: bool,
    pub capabilities: &'a [Capability],
    pub batch_models: &'a [BatchModel],
}

/// What one selection attempt came to.
pub enum Selected {
    Ok(Selection),
    /// Eligible backends exist but every one is at capacity right now.
    Full,
    Err(RouteError),
}

impl Routing {
    pub(crate) fn try_select_auto(&self, scope: Scope, session: &str, score: Option<u16>) -> Result<Option<(String, Selection)>, RouteError> {
        let auto = self.config.routing.auto.as_ref().expect("auto request was checked");
        let mut sessions = self.shared.auto_sessions.as_ref().expect("enabled auto session store").lock();
        let key = (scope, session.to_owned());
        let ttl = Duration::from_secs(self.config.routing.session_ttl_secs);
        if sessions.peek(&key).is_some_and(|entry| entry.active == 0 && entry.last.elapsed() > ttl) {
            sessions.pop(&key);
        }
        let pinned = sessions.peek(&key);
        let recommends_economy = score.is_some_and(|score| (auto.economy_threshold_bps..=10_000).contains(&score));
        let alias = if let Some(pinned) = pinned {
            &pinned.alias
        } else if auto.mode == AutoMode::Enforce && recommends_economy {
            &auto.economy_model
        } else {
            &auto.baseline_model
        }
        .clone();
        let new_session = pinned.is_none();
        let evict = if new_session && sessions.len() == sessions.cap().get() {
            Some(sessions.iter().rev().find(|(_, entry)| entry.active == 0).map(|(key, _)| key.clone()).ok_or_else(|| RouteError::new(503, "auto session table is full"))?)
        } else {
            None
        };
        let route =
            Route { alias: &alias, api: Api::Openai, scope, session: Some(session), explicit: None, owners: vec![], needs_pin: false, speech_control: false, capabilities: &[], batch_models: &[] };
        let Some(mut selected) = self.try_select(&route)? else { return Ok(None) };
        if let Some(evict) = evict {
            sessions.pop(&evict);
        }
        if new_session {
            sessions.put(key.clone(), AutoSession { alias: alias.clone(), last: Instant::now(), active: 0 });
        }
        let entry = sessions.get_mut(&key).expect("reserved auto session");
        entry.active += 1;
        entry.last = Instant::now();
        selected.auto_session = Some((self.shared.clone(), key));
        drop(sessions);
        if new_session {
            // A pending first call for this session may have been waiting in the other pool.
            self.capacity_changed();
        }
        tracing::debug!(mode = ?auto.mode, score, recommends_economy, pinned = !new_session, selected_alias = %alias, "auto model selection");
        Ok(Some((alias, selected)))
    }

    /// Selects, waiting while the eligible backends are full, until `deadline`.
    pub async fn select_wait(&self, route: &Route<'_>, deadline: Instant) -> Result<Selection, RouteError> {
        wait_for_selection(&self.shared.freed, deadline, || self.try_select(route)).await
    }

    pub fn select(&self, r: &Route<'_>) -> Selected {
        match self.try_select(r) {
            Ok(Some(selection)) => Selected::Ok(selection),
            Ok(None) => Selected::Full,
            Err(error) => Selected::Err(error),
        }
    }

    fn supports_binding(&self, binding: &super::Binding, route: &Route<'_>) -> bool {
        let supports = |binding: &super::Binding, required: &[Capability]| binding.capabilities.as_ref().is_none_or(|supported| required.iter().all(|capability| supported.contains(capability)));
        self.backends[binding.backend].config.apis.contains(&route.api)
            && supports(binding, route.capabilities)
            && route
                .batch_models
                .iter()
                .all(|model| self.pools.get(&model.alias).is_some_and(|pool| pool.bindings.iter().any(|other| other.backend == binding.backend && supports(other, &model.capabilities))))
    }

    pub(crate) fn try_select(&self, r: &Route<'_>) -> Result<Option<Selection>, RouteError> {
        self.try_select_with_session(r, false)
    }

    // Check the worker's current snapshot after every capacity wait. A
    // configuration reload may have changed the pool since the first part.
    pub(crate) fn validate_upload_pool(&self, r: &Route<'_>) -> Result<(), RouteError> {
        let pool = self.pools.get(r.alias).ok_or_else(|| RouteError::new(404, "unknown public model"))?;
        let images = r.capabilities.contains(&Capability::ImageInput);
        let mut found = false;
        for binding in &pool.bindings {
            let backend = &self.backends[binding.backend];
            if r.explicit.is_some_and(|id| id != backend.id) {
                continue;
            }
            let supports_images = binding.capabilities.as_ref().is_none_or(|caps| caps.contains(&Capability::ImageInput));
            if !self.supports_binding(binding, r) || backend.config.auth.scheme == apibond_config::AuthScheme::ModuToken || supports_images != images {
                return Err(RouteError::new(409, "backend pool does not match the streaming upload route"));
            }
            found = true;
        }
        if !found {
            return Err(RouteError::new(400, "backend is not bound to this public model"));
        }
        Ok(())
    }

    pub(crate) fn try_select_with_session(&self, r: &Route<'_>, provisional: bool) -> Result<Option<Selection>, RouteError> {
        let pool = self.pools.get(r.alias).ok_or_else(|| RouteError::new(404, "unknown public model"))?;
        let mut sessions = pool.sessions.lock();
        let key = r.session.map(|s| (r.scope, s.to_string()));
        let ttl = Duration::from_secs(self.config.routing.session_ttl_secs);
        if let Some(k) = &key {
            let expire = sessions.entries.peek(k).is_some_and(|s| s.active == 0 && s.last.elapsed() >= ttl);
            if expire {
                sessions.remove(k);
            }
        }
        let explicit = r.explicit.map(|id| self.backends.iter().position(|b| b.id == id).ok_or_else(|| RouteError::new(400, "unknown backend ID"))).transpose()?;
        let mut forced = None;
        for owner in &r.owners {
            let index = self.owner_index(owner).ok_or_else(|| RouteError::new(409, "state owner no longer serves its model"))?;
            if forced.is_some_and(|b| b != index) {
                return Err(RouteError::new(409, "state handles belong to different backends"));
            }
            forced = Some(index);
        }
        let pinned = if let Some(session) = key.as_ref().and_then(|k| sessions.entries.peek(k)) {
            let binding = pool.bindings.iter().find(|binding| binding.identity == session.binding);
            // An unverified prefix cannot authorize a stateful request or
            // choose its backend. Selection drop wakes this waiter.
            if session.provisional && !provisional && (explicit.is_none() || explicit != binding.map(|b| b.backend)) {
                return Ok(None);
            }
            binding.map(|binding| binding.backend)
        } else {
            None
        };
        for candidate in [explicit, pinned].into_iter().flatten() {
            if forced.is_some_and(|b| b != candidate) {
                return Err(RouteError::new(409, "state owner conflicts with session or explicit backend"));
            }
            if !r.owners.is_empty() || explicit.is_some() {
                forced = Some(candidate);
            }
        }
        if r.needs_pin && forced.is_none() {
            forced = explicit.or(pinned);
            if forced.is_none() {
                return Err(RouteError::new(409, "unknown state owner; supply an existing session or x-apibond-backend"));
            }
        }
        let mut preferred = forced.or(pinned);
        if let Some(index) = preferred {
            let binding = pool.bindings.iter().find(|b| b.backend == index).ok_or_else(|| RouteError::new(409, "owner is outside the selected model pool"))?;
            let b = &self.backends[binding.backend];
            if !self.supports_binding(binding, r) {
                if forced.is_some() || !b.config.apis.contains(&r.api) || key.as_ref().is_some_and(|k| sessions.entries.peek(k).is_some_and(|session| session.active > 0)) {
                    return Err(RouteError::new(409, "pinned backend does not support the requested API or capability"));
                }
                preferred = None;
            }
            if preferred.is_some() && !b.available() {
                if forced.is_some() || r.needs_pin || !r.owners.is_empty() {
                    return Err(RouteError::new(503, "state owner is unavailable"));
                }
                if let Some(k) = &key
                    && sessions.entries.get(k).is_some_and(|s| s.active > 0)
                {
                    return Err(RouteError::new(503, "session still has requests on unavailable backend"));
                }
                preferred = None;
            }
        }
        let mut candidates = pool
            .bindings
            .iter()
            .enumerate()
            .filter(|(_, binding)| {
                let b = &self.backends[binding.backend];
                self.supports_binding(binding, r) && b.available() && preferred.is_none_or(|p| p == binding.backend)
            })
            .map(|(position, binding)| {
                let backend = &self.backends[binding.backend];
                let load = backend.active.load(Ordering::Relaxed).saturating_add(backend.queue.load(Ordering::Relaxed));
                (position, binding, load, sessions.counts.get(&binding.identity).copied().unwrap_or(0))
            })
            .collect::<Vec<_>>();
        if candidates.is_empty() {
            if (!r.capabilities.is_empty() || !r.batch_models.is_empty())
                && pool.bindings.iter().any(|b| self.backends[b.backend].config.apis.contains(&r.api))
                && !pool.bindings.iter().any(|b| self.supports_binding(b, r))
            {
                return Err(RouteError::new(400, "no backend supports all requested model capabilities"));
            }
            return Err(RouteError::new(503, "no eligible backend has free capacity"));
        }
        let count = pool.bindings.len();
        if pool.prioritized && self.config.models[r.alias].priority_first {
            candidates.sort_by_key(|(position, binding, load, _)| (binding.priority, *load != 0, *position));
        } else if pool.prioritized {
            candidates.sort_by_key(|(position, binding, load, _)| (*load != 0, binding.priority, *position));
        } else {
            let cursor = sessions.cursor;
            candidates.sort_by(|(ai, a, load_a, sa), (bi, b, load_b, sb)| {
                let ab = &self.backends[a.backend];
                let bb = &self.backends[b.backend];
                let compare = (*load_a as u128 * bb.config.capacity as u128).cmp(&(*load_b as u128 * ab.config.capacity as u128));
                compare
                    .then_with(|| (*sa as u128 * bb.config.capacity as u128).cmp(&(*sb as u128 * ab.config.capacity as u128)))
                    .then_with(|| ((ai + count - cursor % count) % count).cmp(&((bi + count - cursor % count) % count)))
            });
        }
        for (position, binding, _, _) in candidates {
            let backend = &self.backends[binding.backend];
            let capacity = if r.speech_control { backend.reserve_speech_control() } else { backend.reserve() };
            let Some(capacity) = capacity else { continue };
            if let Some(k) = &key {
                if sessions.entries.peek(k).is_some_and(|entry| entry.binding != binding.identity) {
                    if provisional {
                        return Err(RouteError::new(503, "changing a session binding requires a verified upload"));
                    }
                    sessions.remove(k);
                }
                if !sessions.entries.contains(k) && sessions.entries.len() >= self.config.routing.max_sessions_per_model {
                    let evict = sessions.entries.iter().rev().find(|(_, s)| s.active == 0 && (!provisional || s.last.elapsed() >= ttl)).map(|(k, _)| k.clone());
                    match evict {
                        Some(old) => sessions.remove(&old),
                        None => return Err(RouteError::new(503, "session table is full")),
                    }
                }
                if !sessions.entries.contains(k) {
                    *sessions.counts.entry(binding.identity).or_default() += 1;
                    sessions.entries.put(k.clone(), Session { binding: binding.identity, last: Instant::now(), active: 0, provisional });
                }
                let entry = if provisional { sessions.entries.peek_mut(k) } else { sessions.entries.get_mut(k) };
                if let Some(entry) = entry {
                    entry.provisional &= provisional;
                    entry.active += 1;
                    if !provisional {
                        entry.last = Instant::now();
                    }
                }
            }
            sessions.cursor = (position + 1) % count;
            return Ok(Some(Selection {
                backend: self.backends[binding.backend].clone(),
                backend_index: binding.backend,
                upstream_model: binding.model.clone(),
                capacity,
                session: key.map(|k| (pool.clone(), k, binding.identity)),
                provisional,
                auto_session: None,
            }));
        }
        Ok(None)
    }
}

pub(super) async fn wait_for_selection<T>(freed: &tokio::sync::Notify, deadline: Instant, mut attempt: impl FnMut() -> Result<Option<T>, RouteError>) -> Result<T, RouteError> {
    loop {
        let notified = freed.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if let Some(selection) = attempt()? {
            return Ok(selection);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || tokio::time::timeout(left, notified).await.is_err() {
            return Err(RouteError::new(503, "no eligible backend had free capacity before the call deadline"));
        }
    }
}
