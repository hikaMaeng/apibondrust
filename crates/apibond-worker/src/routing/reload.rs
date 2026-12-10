//! The current configuration and the state shared by its routing snapshots.

use super::{RouteError, Routing, select::wait_for_selection};
use apibond_config::{Config, Env};
use parking_lot::RwLock;
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{Notify, watch};

struct Current {
    routing: Arc<Routing>,
    sha256: String,
}

pub struct RoutingTable {
    current: RwLock<Current>,
    freed: Arc<Notify>,
    changed: watch::Sender<()>,
    pub call_slots: u32,
}

#[derive(Debug, Serialize)]
pub struct ReloadResult {
    pub sha256: String,
    pub changed: bool,
    pub changed_backends: Vec<String>,
    pub changed_models: Vec<String>,
    pub default_models_changed: bool,
    pub call_slots: u32,
}

#[derive(Debug)]
pub enum ReloadError {
    Invalid(String),
    RestartRequired(Vec<&'static str>),
}

impl RoutingTable {
    pub fn new(config: Config, env: &dyn Env) -> apibond_config::Result<Self> {
        let sha256 = digest(&serde_json::to_vec(&config).expect("serializable configuration"));
        Ok(Self::from_routing(Routing::new(config, env)?, sha256))
    }

    pub fn from_bytes(bytes: &[u8], env: &dyn Env) -> apibond_config::Result<Self> {
        let config = Config::parse(bytes, env)?;
        Ok(Self::from_routing(Routing::build(config, env, None)?, digest(bytes)))
    }

    fn from_routing(routing: Arc<Routing>, sha256: String) -> Self {
        let call_slots = routing.config.events.slots.unwrap_or_else(|| u32::try_from(routing.capacity()).unwrap_or(u32::MAX));
        let freed = routing.shared.freed.clone();
        let (changed, _) = watch::channel(());
        Self { current: RwLock::new(Current { routing, sha256 }), freed, changed, call_slots }
    }

    pub fn snapshot(&self) -> Arc<Routing> {
        self.current.read().routing.clone()
    }

    pub(crate) fn changes(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }

    pub(crate) async fn select_wait<T>(&self, deadline: Instant, mut attempt: impl FnMut(&Arc<Routing>) -> Result<Option<T>, RouteError>) -> Result<T, RouteError> {
        // Resolve ownership, select and reserve under the same read guard.
        wait_for_selection(&self.freed, deadline, || attempt(&self.current.read().routing)).await
    }

    pub fn status(&self) -> Value {
        let current = self.current.read();
        let mut status = current.routing.status();
        status["config"] = json!({"sha256":current.sha256,"call_slots":self.call_slots});
        status
    }

    pub(crate) fn apply(&self, bytes: &[u8], env: &dyn Env) -> Result<ReloadResult, ReloadError> {
        let candidate = Config::parse(bytes, env).map_err(ReloadError::Invalid)?;
        let sha256 = digest(bytes);
        let mut current = self.current.write();
        let old = &current.routing.config;
        let fields = restart_required(old, &candidate);
        if !fields.is_empty() {
            return Err(ReloadError::RestartRequired(fields));
        }
        let result = ReloadResult {
            sha256: sha256.clone(),
            changed: old != &candidate,
            changed_backends: changed_keys(&old.backends, &candidate.backends),
            changed_models: changed_keys(&old.models, &candidate.models),
            default_models_changed: old.routing.default_models != candidate.routing.default_models,
            call_slots: self.call_slots,
        };
        if result.changed {
            current.routing = Routing::build(candidate, env, Some(&current.routing)).map_err(ReloadError::Invalid)?;
        }
        current.sha256 = sha256;
        drop(current);
        if result.changed {
            self.freed.notify_waiters();
            self.changed.send_replace(());
        }
        Ok(result)
    }
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn changed_keys<T: PartialEq>(old: &BTreeMap<String, T>, next: &BTreeMap<String, T>) -> Vec<String> {
    old.keys().chain(next.keys()).filter(|&id| old.get(id) != next.get(id)).cloned().collect::<BTreeSet<_>>().into_iter().collect()
}

fn restart_required(old: &Config, next: &Config) -> Vec<&'static str> {
    let mut routing = next.routing.clone();
    routing.default_models.clone_from(&old.routing.default_models);
    [
        ("schema_version", old.schema_version != next.schema_version),
        ("listen", old.listen != next.listen),
        ("inbound_auth", old.inbound_auth != next.inbound_auth),
        ("runtime", old.runtime != next.runtime),
        ("limits", old.limits != next.limits),
        ("transport", old.transport != next.transport),
        ("events", old.events != next.events),
        ("routing", old.routing != routing),
        ("decisions", old.decisions != next.decisions),
        ("public_models", old.public_models() != next.public_models()),
    ]
    .into_iter()
    .filter_map(|(field, changed)| changed.then_some(field))
    .collect()
}
