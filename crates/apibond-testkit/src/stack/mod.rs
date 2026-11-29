//! apibond in one process: event engines reached through the SDK's `Local`
//! connector, the worker and the gateway exactly as their programs start
//! them, and the gateway's router on a loopback port. The contract tests
//! run against this; the acceptance harness runs the real programs instead.

use crate::serve::{Server, serve};
use apibond_config::{AdminConfig, Config};
use apibond_gateway::Gateway;
use apibond_worker::ApibondWorker;
use apibond_worker::routing::RoutingTable;
use ruvent::{Engine, EngineConfig};
use ruvent_client::link::Local;
use ruvent_client::servers::Servers;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

pub struct Stack {
    pub proxy: Server,
    pub gateway: Arc<Gateway>,
    pub worker: ApibondWorker,
    pub engines: Vec<Engine>,
    pub local: Arc<Local>,
    pub servers: Servers,
    pub client: reqwest::Client,
    pub env: HashMap<String, String>,
    /// The first inbound key, for the stack's own status calls.
    pub bearer: Option<String>,
}

/// A fresh scratch directory for one stack's parts.
pub fn scratch(name: &str) -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!("apibondrust-{name}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

pub fn client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().expect("client")
}

impl Stack {
    /// `servers` engines, a worker and a gateway over them.
    pub async fn start(config: Config, env: HashMap<String, String>, servers: usize) -> Stack {
        Self::start_inner(config, env, servers, None).await
    }

    pub async fn start_with_admin(config: Config, env: HashMap<String, String>, servers: usize, path: PathBuf) -> Stack {
        Self::start_inner(config, env, servers, Some(path)).await
    }

    async fn start_inner(mut config: Config, env: HashMap<String, String>, servers: usize, admin_path: Option<PathBuf>) -> Stack {
        config.events.parts_dir = scratch("parts").to_string_lossy().into_owned();
        let local = Arc::new(Local::new());
        let mut engines = Vec::new();
        let mut names = Vec::new();
        for index in 0..servers {
            let engine = Engine::volatile(EngineConfig::default()).await;
            local.insert(format!("s{index}"), engine.clone());
            engines.push(engine);
            names.push(format!("s{index}"));
        }
        let list = Servers::new(&names);
        let admin = |path| AdminConfig::from_env(path, &env).expect("valid admin token");
        let worker_admin = admin_path.clone().and_then(admin);
        let routing = Arc::new(RoutingTable::new(config.clone(), &env).expect("valid config"));
        let worker = ApibondWorker::start_with_routing(routing, local.clone(), &list, "", worker_admin).expect("worker starts");
        let gateway = Gateway::start(config, &env, local.clone(), &list, "").expect("gateway starts");
        let proxy = serve(apibond_gateway::router_with_admin(gateway.clone(), admin_path.and_then(admin))).await;
        let bearer = match &gateway.config.inbound_auth {
            apibond_config::InboundAuth::Keys { key_envs } => key_envs.first().and_then(|name| env.get(name)).map(|key| format!("Bearer {key}")),
            apibond_config::InboundAuth::None => None,
        };
        let stack = Stack { proxy, gateway, worker, engines, local, servers: list, client: client(), env, bearer };
        stack.ready(servers).await;
        stack
    }

    /// Waits until the gateway observes every event server and a status call
    /// goes round trip (the worker has joined too).
    pub async fn ready(&self, servers: usize) {
        tokio::time::timeout(Duration::from_secs(20), async {
            while self.gateway.observing() < servers {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            loop {
                if let Ok(response) = self.status_request().send().await
                    && response.status() == 200
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("stack ready");
    }

    pub fn post(&self, path: &str, value: serde_json::Value) -> reqwest::RequestBuilder {
        self.client.post(format!("{}{path}", self.proxy.url)).header("content-type", "application/json").body(value.to_string())
    }

    fn status_request(&self) -> reqwest::RequestBuilder {
        let request = self.client.get(format!("{}/status", self.proxy.url));
        match &self.bearer {
            Some(bearer) => request.header("authorization", bearer),
            None => request,
        }
    }

    pub async fn status(&self) -> serde_json::Value {
        let text = self.status_request().send().await.expect("status").text().await.expect("status body");
        serde_json::from_str(&text).expect("status JSON")
    }

    /// Every backend's capacity and every gateway permit given back.
    pub async fn wait_idle(&self) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if self.worker.routing.snapshot().backends.iter().all(|b| b.active.load(Ordering::Relaxed) == 0)
                    && self.gateway.requests.available_permits() == self.gateway.config.limits.max_open_requests
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("capacity leaked");
    }
}
