//! The apibond worker: the half of apibond that talks to the inference servers.
//!
//! It joins `apibond.call` and `apibond.part` on every event server with a
//! window as wide as its backend capacity, and for every call it starts it
//! routes (session table, load, state ownership), relays the upstream
//! response as fragments, and registers the result on the gateway's reply
//! channel together with its completion.
//!
//! | module | what it is |
//! | --- | --- |
//! | [`routing`] | backends, model pools, the session and ownership tables, selection |
//! | [`relay`] | one call from start to result: upstream request, response relay |
//! | [`parts`] | the local part store for large request bodies |
//! | [`cancel`] | client disconnects observed as dispatch events |
//! | [`maintenance`] | the optional backend health and queue probes |
//! | [`service`] | the two services and their windows |

pub mod cancel;
pub mod maintenance;
pub mod parts;
pub mod relay;
pub mod routing;
pub mod service;

use apibond_config::{Config, Env};
use cancel::CancelBook;
use parts::PartStore;
use relay::Relay;
use routing::Routing;
use ruvent_client::link::Connector;
use ruvent_client::observer::Observer;
use ruvent_client::servers::ServerList;
use ruvent_client::worker::{Worker, WorkerConfig, WorkerStats};
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinHandle;

/// A running worker. Dropping it without [`ApibondWorker::shutdown`] is a crash.
pub struct ApibondWorker {
    worker: Option<Worker>,
    pub routing: Arc<Routing>,
    pub relay: Arc<Relay>,
    _observer: Observer,
    cancels: JoinHandle<()>,
    maintenance: Option<JoinHandle<()>>,
}

impl Drop for ApibondWorker {
    fn drop(&mut self) {
        self.cancels.abort();
        if let Some(task) = &self.maintenance {
            task.abort();
        }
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
        let credential = credential.into();
        let client = http_client(&config)?;
        let routing = Routing::new(config.clone(), env)?;
        let events = config.events.clone();
        let parts = Arc::new(PartStore::new(&events.parts_dir, Duration::from_secs(events.series_keep_secs)));
        let cancels = Arc::new(CancelBook::default());
        let slots = events.slots.unwrap_or_else(|| u32::try_from(routing.capacity()).unwrap_or(u32::MAX));
        let relay = Arc::new(Relay { routing: routing.clone(), client: client.clone(), parts: parts.clone(), cancels: cancels.clone(), events: events.clone(), per_server: Default::default() });
        let (observer, cancel_task) = cancels.watch(connector.clone(), servers, credential.clone());
        let worker_config = WorkerConfig {
            credential,
            result_keep: Duration::from_millis(events.result_keep_ms),
            shutdown_grace: Duration::from_secs(config.transport.shutdown_timeout_secs),
            ..WorkerConfig::default()
        };
        let worker = Worker::builder(connector, servers)
            .service(service::calls(&relay, slots))
            .service(service::status(&relay))
            .service(service::parts(&parts, events.part_slots))
            .config(worker_config)
            .start();
        let maintenance = maintenance::spawn(&routing, client);
        Ok(ApibondWorker { worker: Some(worker), routing, relay, _observer: observer, cancels: cancel_task, maintenance })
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
