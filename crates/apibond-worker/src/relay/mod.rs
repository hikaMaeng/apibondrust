//! One call, from its start to its result (the original `proxy.rs` upstream half).
//!
//! ```text
//! Assign(call) ─► routing: owners, pins, load ─► wait for capacity (event) ─► body (inline | parts)
//!   ─► upstream request (rewrite, credentials) ─► response: Complete | head + fragments + End | Abort
//!   ─► outcome on the call's channel (a dispatch follow-up of the completion: one step) ─► Complete
//! ```
//!
//! Every failure is an outcome, never a handler error: an apibond error is
//! answered with its status (`Outcome::Fail`), so the call is completed once
//! and never run again. Only a panic would release the event for another run.

mod body;
mod response;

use crate::cancel::{CancelBook, Registration};
use crate::parts::PartStore;
use crate::routing::{Route, RouteError, Routing, RoutingTable, Scope, Selection};
use apibond_config::{Events, valid_id};
use apibond_wire::names::OUTCOME;
use apibond_wire::{BodyRef, CallHead, Headers, Outcome};
use axum::http::{HeaderMap, HeaderName, HeaderValue};
use bytes::Bytes;
use parking_lot::Mutex;
use response::Relayed;
use ruvent_client::worker::{Context, Retry};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub struct Relay {
    pub routing: Arc<RoutingTable>,
    pub client: reqwest::Client,
    pub parts: Arc<PartStore>,
    pub cancels: Arc<CancelBook>,
    pub events: Events,
    /// Calls started per event server.
    ///
    /// | key | event server address |
    /// | --- | --- |
    /// | scope | this worker |
    /// | lifetime | worker start ~ drop |
    /// | bound | servers listed |
    /// | cleared by | never (counters) |
    pub per_server: Mutex<BTreeMap<String, u64>>,
}

impl Relay {
    /// The `call` handler.
    pub async fn handle(self: Arc<Self>, cx: Context) -> Result<(), Retry> {
        let started = Instant::now();
        *self.per_server.lock().entry(cx.server().to_owned()).or_default() += 1;
        let (head, headers, body) = match CallHead::decode(cx.payload()) {
            Ok(decoded) => decoded,
            Err(error) => {
                // Nothing to answer with: the gateway's own limit answers its client.
                tracing::warn!(%error, "an undecodable call is completed unanswered");
                return Ok(());
            }
        };
        // The event servers count failures and never act on them: the limit is ours.
        if cx.failures() >= self.events.max_failures {
            let message = format!("the call failed {} times; apibond gives up (events.max_failures)", cx.failures());
            cx.emit_dispatch(cx.channel(), OUTCOME, Outcome::fail(502, message).encode());
            return Ok(());
        }
        let registration = self.cancels.register(cx.channel()).await;
        let series = match &head.body {
            BodyRef::Series { id, .. } => Some(id.clone()),
            BodyRef::Inline => None,
        };
        let outcome = self.call(&cx, &head, headers, body, &registration, started).await.unwrap_or_else(|e| Outcome::fail(e.status, e.message));
        if let Some(id) = series {
            self.parts.remove(&id).await;
        }
        drop(registration);
        cx.emit_dispatch(cx.channel(), OUTCOME, outcome.encode());
        Ok(())
    }

    /// The `status` handler.
    pub async fn status(self: Arc<Self>, cx: Context) -> Result<(), Retry> {
        let mut status = self.routing.status();
        status["events"] = serde_json::json!({ "calls_per_server": *self.per_server.lock() });
        // The ask's own channel is where the answer goes.
        cx.emit_dispatch(cx.channel(), OUTCOME, Outcome::Status(Bytes::from(status.to_string())).encode());
        Ok(())
    }

    async fn call(&self, cx: &Context, head: &CallHead, headers: Headers, body: Bytes, registration: &Registration, started: Instant) -> Result<Outcome, RouteError> {
        let deadline = started + Duration::from_millis(head.deadline_ms);
        let scope = parse_scope(&head.scope)?;
        let provider = head.api.provider();
        let (routing, alias, selection) = tokio::select! {
            selected = self.routing.select_wait(deadline, |routing| {
                Ok(select(routing, head, scope)?.map(|(alias, selection)| (routing.clone(), alias, selection)))
            }) => selected?,
            _ = registration.wake.notified() => return Ok(Outcome::Abort { fragments: 0, message: "cancelled by the client".into() }),
        };
        let source = match &head.body {
            BodyRef::Inline => body::Source::Inline(body),
            BodyRef::Series { id, count, len } => {
                let series = tokio::select! {
                    series = self.parts.wait(id, *count, *len, deadline) => series.map_err(|message| RouteError::new(504, message))?,
                    _ = registration.wake.notified() => return Ok(Outcome::Abort { fragments: 0, message: "cancelled by the client".into() }),
                };
                body::Source::Series(series)
            }
        };
        let rewrite = (!head.raw && head.model_span.is_some()).then_some(selection.upstream_model.as_str());
        let (upstream_body, len) = body::build(source, head.model_span, rewrite);
        let method = reqwest::Method::from_bytes(head.method.as_bytes()).map_err(|_| RouteError::new(400, "invalid method"))?;
        let mut upstream_headers = to_header_map(&headers);
        selection.backend.auth_headers(head.api, &mut upstream_headers);
        if head.observe {
            upstream_headers.insert("accept-encoding", HeaderValue::from_static("identity"));
        }
        let bodiless = len == 0 && matches!(method, reqwest::Method::GET | reqwest::Method::HEAD | reqwest::Method::DELETE);
        let mut request = self.client.request(method, selection.backend.url(&head.path_query));
        if !bodiless {
            upstream_headers.insert("content-length", HeaderValue::from_str(&len.to_string()).expect("digits"));
            request = request.body(upstream_body);
        }
        let send = request.headers(upstream_headers).send();
        let transport = &routing.config.transport;
        let result = tokio::select! {
            result = async {
                match transport.header_timeout_ms {
                    Some(ms) => tokio::time::timeout(Duration::from_millis(ms), send).await.map_err(|_| RouteError::new(504, "configured upstream header timeout elapsed")),
                    None => Ok(send.await),
                }
            } => result?,
            _ = registration.wake.notified() => return Ok(Outcome::Abort { fragments: 0, message: "cancelled by the client".into() }),
        };
        let upstream = match result {
            Ok(response) => response,
            Err(error) => {
                if error.is_connect() {
                    selection.backend.failed_connect();
                }
                return Err(RouteError::new(502, "upstream transport failed (request was not replayed)"));
            }
        };
        if head.observe && upstream.status().is_success() && upstream.headers().get("content-encoding").is_some_and(|v| v != "identity") {
            return Err(RouteError::new(502, "upstream ignored identity encoding on a state-producing response"));
        }
        let relayed = Relayed {
            cx,
            channel: cx.channel(),
            routing: &routing,
            selection: &selection,
            scope,
            provider,
            alias: &alias,
            observe: head.observe,
            cancel: &registration.wake,
            idle: transport.body_idle_timeout_ms.map(Duration::from_millis),
            inline_limit: self.events.inline_response_bytes,
            fragment_limit: self.events.fragment_bytes,
        };
        Ok(relayed.relay(upstream).await)
    }
}

fn select(routing: &Routing, head: &CallHead, scope: Scope) -> Result<Option<(String, Selection)>, RouteError> {
    let provider = head.api.provider();
    let mut owners = Vec::new();
    let mut unknown = false;
    if let Some(id) = &head.previous {
        match routing.owner(scope, provider, id) {
            Some(owner) => owners.push(owner),
            None => unknown = true,
        }
    }
    for id in &head.files {
        match routing.owner(scope, provider, id) {
            Some(owner) => owners.push(owner),
            None if routing.config.routing.strict_file_ownership => unknown = true,
            None => {}
        }
    }
    if let Some(id) = &head.resource {
        valid_id(id).map_err(|e| RouteError::new(400, e))?;
        match routing.owner(scope, provider, id) {
            Some(owner) => owners.push(owner),
            None => unknown = true,
        }
    }
    let alias = head
        .alias
        .clone()
        .or_else(|| owners.first().map(|o| o.alias.clone()))
        .or_else(|| routing.config.routing.default_models.get(&head.api).cloned())
        .ok_or_else(|| RouteError::new(400, "supply a public model (x-apibond-model for files and unknown resource URLs)"))?;
    let pool = routing.pools.get(&alias).ok_or_else(|| RouteError::new(404, "unknown public model"))?;
    if head.raw && !pool.allow_raw {
        return Err(RouteError::new(400, "raw mode is not enabled for this model"));
    }
    let route = Route { alias: &alias, api: head.api, scope, session: head.session.as_deref(), explicit: head.explicit.as_deref(), owners, needs_pin: unknown || head.untracked_state };
    Ok(routing.try_select(&route)?.map(|selection| (alias, selection)))
}

fn parse_scope(hex: &str) -> Result<Scope, RouteError> {
    let bad = || RouteError::new(400, "invalid scope");
    if hex.len() != 64 {
        return Err(bad());
    }
    let mut scope = [0u8; 32];
    for (i, byte) in scope.iter_mut().enumerate() {
        *byte = u8::from_str_radix(hex.get(i * 2..i * 2 + 2).ok_or_else(bad)?, 16).map_err(|_| bad())?;
    }
    Ok(scope)
}

fn to_header_map(headers: &Headers) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (name, value) in headers {
        if let (Ok(name), Ok(value)) = (HeaderName::from_bytes(name.as_bytes()), HeaderValue::from_bytes(value)) {
            map.append(name, value);
        }
    }
    map
}
