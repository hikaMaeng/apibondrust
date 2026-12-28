//! The apibond worker: the half of apibond that talks to the inference servers.
//!
//! It joins the call, status and part types on every event server — by type,
//! on no channel: every request is a channel of its own — with a call window
//! as wide as its backend capacity. For every call it starts it routes
//! (session table, load, state ownership), relays the upstream response as
//! fragments on the call's own channel, and registers the result there
//! together with its completion.
//!
//! | module | what it is |
//! | --- | --- |
//! | [`routing`] | backends, model pools, the session and ownership tables, selection |
//! | [`relay`] | one call from start to result: upstream request, response relay |
//! | [`parts`] | the local part store for large request bodies |
//! | [`cancel`] | client disconnects: a cancel on the running call's channel |
//! | [`maintenance`] | the optional backend health and queue probes |
//! | [`service`] | the three services (by type) and their windows |

mod admin;
pub mod cancel;
pub mod maintenance;
pub mod parts;
pub mod relay;
mod replies;
pub mod routing;
pub mod service;

use apibond_config::{AdminConfig, Config, Env};
use cancel::CancelBook;
use parts::PartStore;
use relay::Relay;
use routing::RoutingTable;
use ruvent_client::link::Connector;
use ruvent_client::servers::ServerList;
use ruvent_client::worker::{Worker, WorkerConfig, WorkerStats};
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinHandle;

/// A running worker. Dropping it without [`ApibondWorker::shutdown`] is a crash.
pub struct ApibondWorker {
    worker: Option<Worker>,
    pub routing: Arc<RoutingTable>,
    pub relay: Arc<Relay>,
    cancels: JoinHandle<()>,
    maintenance: JoinHandle<()>,
}

impl Drop for ApibondWorker {
    fn drop(&mut self) {
        self.cancels.abort();
        self.maintenance.abort();
    }
}

/// The HTTP client the original proxy uses for backends.
pub fn http_client(config: &Config) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_millis(config.transport.connect_timeout_ms))
        .pool_idle_timeout(Duration::from_secs(config.transport.pool_idle_timeout_secs))
        .pool_max_idle_per_host(config.transport.pool_max_idle_per_host)
        .tcp_nodelay(true)
        .build()
        .map_err(|e| format!("HTTP client: {e}"))
}

impl ApibondWorker {
    /// Starts connecting to every event server of `servers`. Returns at once.
    pub fn start(config: Config, env: &dyn Env, connector: Arc<dyn Connector>, servers: &dyn ServerList, credential: impl Into<String>) -> Result<Self, String> {
        Self::start_with_routing(Arc::new(RoutingTable::new(config, env)?), connector, servers, credential, None)
    }

    pub fn start_with_routing(routing: Arc<RoutingTable>, connector: Arc<dyn Connector>, servers: &dyn ServerList, credential: impl Into<String>, admin: Option<AdminConfig>) -> Result<Self, String> {
        let startup = routing.snapshot();
        let config = &startup.config;
        let credential = credential.into();
        let client = http_client(config)?;
        let events = config.events.clone();
        let parts = Arc::new(PartStore::with_budget(&events.parts_dir, Duration::from_secs(events.series_keep_secs), events.part_memory_bytes));
        parts.start_sweeper();
        let (cancels, cancel_task) = CancelBook::watch(connector.clone(), servers, credential.clone());
        let slots = routing.call_slots;
        let replies = replies::Replies::new(connector.clone(), servers, credential.clone(), events.clone());
        let relay = Arc::new(Relay { routing: routing.clone(), client: client.clone(), parts: parts.clone(), cancels, events: events.clone(), per_server: Default::default(), replies });
        let worker_config = WorkerConfig { credential, shutdown_grace: Duration::from_secs(config.transport.shutdown_timeout_secs), ..WorkerConfig::default() };
        let worker = Worker::builder(connector, servers)
            .service(service::calls(&relay, slots))
            .service(service::status(&relay))
            .service(service::speech_control(&relay))
            .service(service::parts(&parts, events.part_slots))
            .config(worker_config);
        let worker = match admin {
            Some(config) => worker.service(admin::service(config, routing.clone())).start(),
            None => worker.start(),
        };
        let maintenance = maintenance::spawn(&routing, client);
        Ok(ApibondWorker { worker: Some(worker), routing, relay, cancels: cancel_task, maintenance })
    }

    pub fn stats(&self) -> WorkerStats {
        self.worker.as_ref().map(Worker::stats).unwrap_or_default()
    }

    /// Windows to 0, running calls finish within the shutdown grace, connections close.
    pub async fn shutdown(mut self) {
        if let Some(worker) = self.worker.take() {
            worker.shutdown().await;
        }
    }
}
