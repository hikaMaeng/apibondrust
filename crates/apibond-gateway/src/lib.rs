//! The apibond gateway: the native HTTP surface of apibond.
//!
//! Each API call becomes one claimable call event, registered through the
//! SDK requester with this instance's reply channel and a fresh
//! correlation; the answer comes back as fragments and a result on that
//! channel. The gateway keeps no routing state: it can be run as many times
//! as wanted, behind any load balancer, without affinity.
//!
//! | module | what it is |
//! | --- | --- |
//! | [`auth`] | inbound credentials and the request's scope |
//! | [`endpoint`] | the route table |
//! | [`session`] | the session id: read in the original precedence, issued when absent |
//! | [`accept`] | body admission, JSON collection, large bodies as part series |
//! | [`dispatch`] | one request to one call event |
//! | [`answer`] | fragments and a result to one HTTP response; cancel on drop |
//! | [`errors`] | apibond's error envelopes |
//! | [`models`] | `GET /v1/models` |

pub mod accept;
pub mod answer;
pub mod auth;
pub mod dispatch;
pub mod endpoint;
pub mod errors;
pub mod models;
pub mod session;

use apibond_config::{Api, Config, Env};
use auth::Keys;
use axum::Router;
use axum::extract::{Request, State};
use axum::http::Method;
use axum::response::{IntoResponse, Response};
use ruvent_client::link::Connector;
use ruvent_client::requester::{Requester, RequesterConfig};
use ruvent_client::servers::ServerList;
use serde_json::json;
use std::sync::Arc;
use tokio::sync::Semaphore;

pub struct Gateway {
    pub config: Config,
    pub keys: Keys,
    /// `limits.max_open_requests`: requests in progress, released when the response ends.
    pub requests: Arc<Semaphore>,
    /// `limits.buffered_json_budget_bytes`: bytes reserved for inspected JSON bodies.
    pub buffer: Arc<Semaphore>,
    pub requester: Requester,
}

impl Gateway {
    /// Starts the requester (and its producer) on every event server. Returns at once.
    pub fn start(config: Config, env: &dyn Env, connector: Arc<dyn Connector>, servers: &dyn ServerList, credential: impl Into<String>) -> Result<Arc<Gateway>, String> {
        config.validate_with(env)?;
        let keys = Keys::load(&config, env)?;
        let requester = Requester::start(connector, servers, RequesterConfig { credential: credential.into(), fragments: config.events.fragments, ..RequesterConfig::default() });
        let requests = Arc::new(Semaphore::new(config.limits.max_open_requests));
        let buffer = Arc::new(Semaphore::new(config.limits.buffered_json_budget_bytes));
        Ok(Arc::new(Gateway { config, keys, requests, buffer, requester }))
    }
}

pub fn router(gateway: Arc<Gateway>) -> Router {
    Router::new().fallback(handle).with_state(gateway)
}

async fn handle(State(gw): State<Arc<Gateway>>, request: Request) -> Response {
    let path = request.uri().path().to_string();
    let err_api = if path.starts_with("/v1/messages") || request.headers().get("x-apibond-api").is_some_and(|v| v == "anthropic") || request.headers().contains_key("anthropic-version") {
        Api::Anthropic
    } else {
        Api::Openai
    };
    if path == "/healthz" && request.method() == Method::GET {
        return axum::Json(json!({"status":"ok","version":env!("CARGO_PKG_VERSION"),"event_servers_joined":gw.requester.joined().len()})).into_response();
    }
    match dispatch::dispatch(gw, request).await {
        Ok(r) => r,
        Err(e) => errors::error(err_api, e),
    }
}
