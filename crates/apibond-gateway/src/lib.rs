//! The apibond gateway: the native HTTP surface of apibond.
//!
//! Each API call is a channel of its own (a UUIDv7) and one claimable call
//! event on it: the gateway subscribes the channel as one fan-out member,
//! registers the call there, and writes what the worker sends back on the
//! same channel to the client, changing only the protocol. The event servers
//! hand the call to a worker by its type and the answer to the gateway by
//! the channel; the gateway sorts nothing out. It keeps no routing state: it can be run as many times as
//! wanted, behind any load balancer, without affinity.
//!
//! | module | what it is |
//! | --- | --- |
//! | [`auth`] | inbound credentials and the request's scope |
//! | [`endpoint`] | the route table |
//! | [`session`] | the session id: read in the original precedence, issued when absent |
//! | [`accept`] | body admission, JSON collection, large bodies as part series |
//! | [`dispatch`] | one request to one call event |
//! | [`answer`] | the request's channel to one HTTP response; cancel (and delete) on drop |
//! | [`errors`] | apibond's error envelopes |
//! | [`models`] | `GET /v1/models` |

pub mod accept;
mod admin;
pub mod answer;
pub mod auth;
pub mod dispatch;
pub mod endpoint;
pub mod errors;
pub mod ingress;
mod lm_studio;
mod mcp;
pub mod models;
pub mod session;
mod telemetry;
mod tokens;

use apibond_config::{Api, Config, Env};
use auth::Keys;
use axum::Router;
use axum::extract::{Request, State};
use axum::http::Method;
use axum::response::{IntoResponse, Response};
use ruvent_client::link::Connector;
use ruvent_client::producer::{Producer, ProducerConfig};
use ruvent_client::servers::{Server, ServerList};
use ruvent_proxy::{Fanout, FanoutConfig, Upstream};
use serde_json::json;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::{Semaphore, watch};

pub struct Gateway {
    pub config: Config,
    pub keys: Keys,
    tokens: tokens::Store,
    /// `limits.max_open_requests`: requests in progress, released when the response ends.
    pub requests: Arc<Semaphore>,
    /// `limits.buffered_json_budget_bytes`: bytes reserved for inspected JSON bodies.
    pub buffer: Arc<Semaphore>,
    /// Registers calls, status asks, body parts and cancels.
    pub producer: Producer,
    /// One member per request in progress, subscribed to its channel.
    pub fanout: Fanout,
    /// Optional data connections. Status and reload stay on the base pair.
    pub pool: apibond_pool::Pool,
    classifier: Option<Arc<lm_studio::Classifier>>,
    decisions: Option<Arc<lm_studio::Classifier>>,
    mcp: Option<mcp::Profiles>,
    telemetry: Arc<telemetry::Buffer>,
}

/// The caller's server list, followed (the fan-out keeps its own handle).
struct Followed(watch::Receiver<BTreeSet<Server>>);

impl ServerList for Followed {
    fn watch(&self) -> watch::Receiver<BTreeSet<Server>> {
        self.0.clone()
    }
}

impl Gateway {
    /// Starts the producer and the fan-out on every event server. Returns at once.
    pub fn start(config: Config, env: &dyn Env, connector: Arc<dyn Connector>, servers: &dyn ServerList, credential: impl Into<String>) -> Result<Arc<Gateway>, String> {
        Self::start_inner(config, env, connector, servers, credential, None)
    }

    /// Starts the gateway with MCP profiles and token settings beside its configuration file.
    pub fn start_with_config_path(config: Config, env: &dyn Env, connector: Arc<dyn Connector>, servers: &dyn ServerList, credential: impl Into<String>, path: &Path) -> Result<Arc<Gateway>, String> {
        Self::start_inner(config, env, connector, servers, credential, Some(path))
    }

    fn start_inner(config: Config, env: &dyn Env, connector: Arc<dyn Connector>, servers: &dyn ServerList, credential: impl Into<String>, path: Option<&Path>) -> Result<Arc<Gateway>, String> {
        config.validate_with(env)?;
        let keys = Keys::load(&config, env)?;
        let tokens = tokens::Store::open(path)?;
        let mcp = path.map(|path| mcp::Profiles::start(path, config.models.keys().cloned())).transpose()?;
        let decisions = config.decisions.as_ref().map(|lm| lm_studio::Classifier::new(lm, env).map(Arc::new)).transpose()?;
        let classifier = if config.routing.auto.as_ref().is_some_and(|auto| auto.mode != apibond_config::AutoMode::Off) {
            let lm = config.auto_lm_studio().expect("validated auto model configuration");
            if Some(lm) == config.decisions.as_ref() { decisions.clone() } else { Some(Arc::new(lm_studio::Classifier::new(lm, env)?)) }
        } else {
            None
        };
        let credential = credential.into();
        let pool = apibond_pool::Pool::gateway(connector.clone(), servers, credential.clone(), &config.events);
        let producer = Producer::start(connector.clone(), servers, ProducerConfig { credential: credential.clone(), ..ProducerConfig::default() });
        // A client that falls `fragment_backlog` answer events behind is detached by the fan-out.
        let fanout_config = FanoutConfig { member_buffer: config.events.fragment_backlog.max(1), ..FanoutConfig::default() };
        let fanout = Fanout::start(fanout_config, Upstream::new(connector, Followed(servers.watch())).credential(credential));
        let requests = Arc::new(Semaphore::new(config.limits.max_open_requests));
        let buffer = Arc::new(Semaphore::new(config.limits.buffered_json_budget_bytes));
        Ok(Arc::new(Gateway { config, keys, tokens, requests, buffer, producer, fanout, pool, classifier, decisions, mcp, telemetry: Arc::default() }))
    }

    /// Event servers whose observation connection is up.
    pub fn observing(&self) -> usize {
        self.fanout.health().servers.iter().filter(|server| server.observing).count()
    }

    fn health(&self) -> Response {
        let observed = self.observing();
        let (code, status) = if observed == 0 { (axum::http::StatusCode::SERVICE_UNAVAILABLE, "event_servers_unavailable") } else { (axum::http::StatusCode::OK, "ok") };
        let active = self.config.limits.max_open_requests.saturating_sub(self.requests.available_permits());
        (code, axum::Json(json!({"status":status,"version":env!("CARGO_PKG_VERSION"),"event_servers_observed":observed,"event_pool":self.pool.stats(),"active_requests":active}))).into_response()
    }
}

pub fn router(gateway: Arc<Gateway>) -> Router {
    Router::new().fallback(handle).with_state(gateway)
}

pub fn router_with_admin(gateway: Arc<Gateway>, admin: Option<apibond_config::AdminConfig>) -> Router {
    let api = router(gateway.clone());
    match admin {
        Some(config) => api.merge(self::admin::router(gateway, config)),
        None => api,
    }
}

async fn handle(State(gw): State<Arc<Gateway>>, mut request: Request) -> Response {
    let path = request.uri().path().to_string();
    let err_api = if path.starts_with("/v1/messages")
        || request.headers().get("x-apibond-api").is_some_and(|v| v == "anthropic")
        || request.headers().contains_key("anthropic-version")
        || request.headers().contains_key("anthropic-beta")
    {
        Api::Anthropic
    } else {
        Api::Openai
    };
    if path == "/healthz" && request.method() == Method::GET {
        return match gw.tokens.authenticate(&mut request, |_| Ok([0; 32])) {
            Ok(_) => gw.health(),
            Err(error) => errors::error(Api::Openai, error),
        };
    }
    match dispatch::dispatch(gw, request).await {
        Ok(r) => r,
        Err(e) => errors::error(err_api, e),
    }
}
