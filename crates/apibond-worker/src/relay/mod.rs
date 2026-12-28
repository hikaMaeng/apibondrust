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
mod collection;
mod response;
mod upload;

use crate::cancel::{CancelBook, Registration};
use crate::parts::PartStore;
use crate::routing::{Route, RouteError, Routing, RoutingTable, Scope, Selection};
use apibond_config::Events;
use apibond_wire::names::OUTCOME;
use apibond_wire::{BodyRef, CallHead, Headers, Outcome, modu};
use axum::http::{HeaderMap, HeaderName, HeaderValue};
use bytes::Bytes;
use parking_lot::Mutex;
use response::Relayed;
use ruvent_client::worker::{Context, Retry};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Run {
    id: [u8; 16],
    started: Instant,
}

pub struct Relay {
    pub(crate) replies: crate::replies::Replies,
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
        let run = Run { id: if head.answer_runs { ruvent_contract::EventId::new_v7().0 } else { [0; 16] }, started };
        // The event servers count failures and never act on them: the limit is ours.
        let streaming = matches!(head.body, BodyRef::Streaming { .. });
        if cx.failures() >= self.events.max_failures || (streaming && cx.failures() != 0) {
            if let BodyRef::Series { id, .. } | BodyRef::Streaming { id, .. } = &head.body {
                self.parts.remove(id).await;
            }
            let message = if streaming { "streaming request cannot be replayed".into() } else { format!("the call failed {} times; apibond gives up (events.max_failures)", cx.failures()) };
            cx.emit_dispatch(cx.channel(), OUTCOME, apibond_wire::answer_packet(run.id, Outcome::fail(502, message).encode()));
            return Ok(());
        }
        let registration = self.cancels.register(cx.channel()).await;
        let series = match &head.body {
            BodyRef::Series { id, .. } | BodyRef::Streaming { id, .. } => Some(id.as_str()),
            BodyRef::Inline => None,
        };
        let pin = series.map(|id| self.parts.pin(id));
        let call = self.call(&cx, &head, headers, body, &registration, &run);
        let result = if let Some(pin) = pin.as_ref().filter(|_| streaming) {
            tokio::select! {
                biased;
                _ = pin.aborted() => Ok(Outcome::Abort { fragments: 0, message: "request upload cancelled".into() }),
                result = call => result,
            }
        } else {
            call.await
        };
        let outcome = result.unwrap_or_else(|e| Outcome::fail(e.status, e.message));
        if let Some(id) = series {
            self.parts.remove(id).await;
        }
        drop(registration);
        cx.emit_dispatch(cx.channel(), OUTCOME, apibond_wire::answer_packet(run.id, outcome.encode()));
        Ok(())
    }

    /// The `status` handler.
    pub async fn status(self: Arc<Self>, cx: Context) -> Result<(), Retry> {
        let mut status = self.routing.status();
        status["events"] = serde_json::json!({ "calls_per_server": *self.per_server.lock(), "reply_pools": self.replies.stats(), "parts":self.parts.stats() });
        // The ask's own channel is where the answer goes.
        cx.emit_dispatch(cx.channel(), OUTCOME, Outcome::Status(Bytes::from(status.to_string())).encode());
        Ok(())
    }

    async fn call(&self, cx: &Context, head: &CallHead, headers: Headers, body: Bytes, registration: &Registration, run: &Run) -> Result<Outcome, RouteError> {
        let deadline = run.started + Duration::from_millis(head.deadline_ms);
        let streaming = matches!(head.body, BodyRef::Streaming { .. });
        if streaming {
            upload::validate(head)?;
        }
        let scope = parse_scope(&head.scope)?;
        let provider = head.api.provider();
        if let Some(result) = tokio::select! {
            result = collection::list(self, cx, run.id, head, &headers, scope, deadline) => result?,
            _ = registration.wake.notified() => return Ok(Outcome::Abort { fragments: 0, message: "cancelled by the client".into() }),
        } {
            return Ok(result);
        }
        let route = |provisional| self.routing.select_wait(deadline, move |routing| Ok(select(routing, head, scope, provisional)?.map(|(alias, selection)| (routing.clone(), alias, selection))));
        let mut verified = None;
        let (routing, alias, selection) = tokio::select! {
            biased;
            _ = registration.wake.notified() => return Ok(Outcome::Abort { fragments: 0, message: "cancelled by the client".into() }),
            result = async {
                let selected = route(streaming).await;
                // A provisional selection cannot evict a pin or rebind an
                // unavailable backend. Once the final part arrives normal
                // selection can do both. No HTTP request has started yet.
                if let BodyRef::Streaming { id, count, len } = &head.body
                    && matches!(&selected, Err(e) if e.status == 503)
                    && Instant::now() < deadline
                {
                    verified = Some(self.parts.wait(id, *count, *len, deadline).await.map_err(|message| RouteError::new(504, message))?);
                    return route(false).await;
                }
                selected
            } => result?,
        };
        let mut upstream_headers = to_header_map(&headers);
        if selection.backend.config.auth.scheme == apibond_config::AuthScheme::ModuToken {
            if streaming || head.method != "POST" || head.path_query != "/v1/chat/completions" || head.raw {
                return Err(RouteError::new(400, "Modu requires Chat Completions"));
            }
            let token = selection.backend.secret.as_deref().expect("validated Modu token");
            let mut proofs = headers.iter().filter(|(name, _)| name == modu::PROOF);
            if !proofs.next().is_some_and(|(_, proof)| modu::verify(token.as_bytes(), cx.channel().0, proof)) || proofs.next().is_some() {
                return Err(RouteError::new(401, "invalid or missing X-Modu-Token"));
            }
            let mut value = HeaderValue::from_str(token).expect("validated credential");
            value.set_sensitive(true);
            upstream_headers.insert(modu::TOKEN, value);
        }
        let (upstream_body, len, progress) = tokio::select! {
            biased;
            _ = registration.wake.notified() => return Ok(Outcome::Abort { fragments: 0, message: "cancelled by the client".into() }),
            upload = self.prepare_body(head, body, &routing, &selection, deadline, verified) => upload?,
        };
        let uploaded = || progress.as_ref().is_none_or(upload::Progress::sent);
        let method = reqwest::Method::from_bytes(head.method.as_bytes()).map_err(|_| RouteError::new(400, "invalid method"))?;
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
            biased;
            _ = registration.wake.notified() => return Ok(Outcome::Abort { fragments: 0, message: "cancelled by the client".into() }),
            _ = async { if let Some(upload) = &progress { upload.deadline(deadline).await; } }, if streaming => {
                return Err(RouteError::new(504, "streaming request body deadline elapsed"));
            }
            result = async {
                match transport.header_timeout_ms {
                    Some(ms) => tokio::time::timeout(Duration::from_millis(ms), send).await.map_err(|_| {
                        if uploaded() {
                            selection.capacity.failed();
                        }
                        RouteError::new(504, "configured upstream header timeout elapsed")
                    }),
                    None => Ok(send.await),
                }
            } => result?,
        };
        if !uploaded() {
            return Err(RouteError::new(502, "upstream closed before request upload completed"));
        }
        let upstream = match result {
            Ok(response) => response,
            Err(error) => {
                if error.is_request() || error.is_connect() || error.is_timeout() {
                    selection.capacity.failed();
                }
                return Err(RouteError::new(502, "upstream transport failed (request was not replayed)"));
            }
        };
        let status = upstream.status();
        selection.capacity.observe_status(status);
        if status.is_success()
            && head.api == apibond_wire::Api::Speech
            && head.resource.is_none()
            && let Some(id) = upstream.headers().get("x-speech-id").and_then(|value| value.to_str().ok())
            && !id.is_empty()
            && id.len() <= 512
            && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            routing.remember(scope, provider, id.to_owned(), &alias, selection.backend_index);
        }
        if head.observe
            && matches!(head.api, apibond_wire::Api::Responses | apibond_wire::Api::Videos | apibond_wire::Api::Music)
            && upstream.status().is_success()
            && upstream.headers().get("content-encoding").is_some_and(|v| v != "identity")
        {
            return Err(RouteError::new(502, "upstream ignored identity encoding on a state-producing response"));
        }
        let relayed = Relayed {
            cx,
            replies: &self.replies,
            run: run.id,
            routing: &routing,
            selection: &selection,
            scope,
            provider,
            alias: &alias,
            observe: head.observe.then(|| apibond_native::probe::Observe::for_path(&head.path_query)),
            cancel: &registration.wake,
            idle: transport.body_idle_timeout_ms.map(Duration::from_millis),
            inline_limit: self.events.inline_response_bytes,
            fragment_limit: self.events.fragment_bytes,
        };
        let outcome = relayed.relay(upstream).await;
        if status.is_success() && matches!(outcome, Outcome::Complete { .. } | Outcome::End { .. }) {
            if streaming {
                selection.confirm_session();
            }
            selection.capacity.succeeded();
        }
        Ok(outcome)
    }

    async fn prepare_body(
        &self,
        head: &CallHead,
        body: Bytes,
        routing: &Routing,
        selection: &Selection,
        deadline: Instant,
        verified: Option<crate::parts::Series>,
    ) -> Result<(reqwest::Body, u64, Option<upload::Progress>), RouteError> {
        let source = match &head.body {
            BodyRef::Inline => body::Source::Inline(body),
            BodyRef::Series { id, count, len } => body::Source::Series(self.parts.wait(id, *count, *len, deadline).await.map_err(|message| RouteError::new(504, message))?),
            BodyRef::Streaming { .. } => {
                let (body, len, progress) = upload::prepare(self.parts.clone(), head, &selection.upstream_model, deadline, verified).await?;
                return Ok((body, len, Some(progress)));
            }
        };
        let rewrite = (!head.raw && head.model_span.is_some()).then_some(selection.upstream_model.as_str());
        let (upstream_body, len) = if head.batch_models.is_empty() {
            body::build(source, head.model_span, rewrite, head.multipart_model)
        } else {
            let models = head.batch_models.iter().map(|model| {
                let binding = routing.pools[&model.alias].bindings.iter().find(|binding| binding.backend == selection.backend_index).expect("selected backend serves every model in the batch");
                (model.span, binding.model.as_str())
            });
            body::batch(source, models)?
        };
        Ok((upstream_body, len, None))
    }
}

fn select(routing: &Routing, head: &CallHead, scope: Scope, provisional: bool) -> Result<Option<(String, Selection)>, RouteError> {
    if head.alias.as_deref() == Some(apibond_config::AUTO_MODEL) && routing.config.routing.auto.is_some() {
        if head.api != apibond_wire::Api::Openai
            || head.method != "POST"
            || head.path_query.split('?').next() != Some("/v1/chat/completions")
            || head.observe
            || head.raw
            || head.resource.is_some()
            || head.explicit.is_some()
            || head.previous.is_some()
            || !head.files.is_empty()
            || head.untracked_state
            || !head.state.is_empty()
            || !head.capabilities.is_empty()
            || !head.batch_models.is_empty()
            || head.model_span.is_none()
        {
            return Err(RouteError::new(400, "invalid auto model request"));
        }
        let session = head.session.as_deref().ok_or_else(|| RouteError::new(400, "auto requires a session"))?;
        return routing.try_select_auto(scope, session, head.auto_score_bps);
    }
    let provider = head.api.provider();
    let mut owners = Vec::new();
    let mut unknown = false;
    for id in head.previous.iter().chain(&head.state).chain(&head.resource) {
        match routing.owner(scope, provider, id) {
            Some(owner) => owners.push(owner),
            None if head.api == apibond_wire::Api::Music => return Err(RouteError::new(404, "unknown or expired music job")),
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
    let alias = head
        .alias
        .as_deref()
        .or_else(|| owners.first().map(|owner| owner.alias.as_str()))
        .or_else(|| if head.model_optional { routing.default_alias(head.api, scope, head.session.as_deref(), head.explicit.as_deref(), &head.capabilities) } else { None })
        .ok_or_else(|| RouteError::new(400, "no public model was supplied or configured for this request"))?
        .to_owned();
    let pool = routing.pools.get(&alias).ok_or_else(|| RouteError::new(404, "unknown public model"))?;
    if head.raw && !pool.allow_raw {
        return Err(RouteError::new(400, "raw mode is not enabled for this model"));
    }
    let route = Route {
        alias: &alias,
        api: head.api,
        scope,
        session: head.session.as_deref(),
        explicit: head.explicit.as_deref(),
        owners,
        needs_pin: (unknown || head.untracked_state) && !routing.single_backend(head.api),
        speech_control: head.api == apibond_wire::Api::Speech && head.resource.is_some(),
        capabilities: &head.capabilities,
        batch_models: &head.batch_models,
    };
    if matches!(head.body, BodyRef::Streaming { .. }) {
        routing.validate_upload_pool(&route)?;
    }
    Ok(routing.try_select_with_session(&route, provisional)?.map(|selection| (alias, selection)))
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
        if name.eq_ignore_ascii_case(modu::PROOF) || name.eq_ignore_ascii_case(modu::TOKEN) {
            continue;
        }
        if let (Ok(name), Ok(value)) = (HeaderName::from_bytes(name.as_bytes()), HeaderValue::from_bytes(value)) {
            map.append(name, value);
        }
    }
    map
}
