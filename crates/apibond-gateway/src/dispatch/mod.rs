//! One HTTP request to one call event (the original `dispatch`, HTTP half).
//!
//! Everything that can be decided without the backends is decided here,
//! before any event is registered: authentication, the route, raw mode, the
//! body's type, encoding, size and JSON shape, the model alias, the session
//! id. Routing — which backend, pins, owners, capacity — is the worker's, at
//! the moment it starts the call.

use crate::Gateway;
use crate::accept::{self, Accepted, Parts};
use crate::answer::{self, CancelGuard, Extra};
use crate::auth;
use crate::endpoint::{endpoint, resource_id};
use crate::errors::{ApiError, failure};
use crate::mcp::{ManagedRequest, Protocol};
use crate::session::{self, header};
use apibond_config::{Api, Capability};
use apibond_native::headers::clean_headers;
use apibond_native::inspect::{self, Metadata};
use apibond_native::multipart;
use apibond_wire::names::{CALL, STATUS};
use apibond_wire::{BodyRef, CallHead, Headers};
use axum::extract::Request;
use axum::http::{HeaderMap, Method};
use axum::response::Response;
use bytes::Bytes;
use ruvent::Envelope;
use std::sync::Arc;

fn json_type(headers: &HeaderMap) -> bool {
    headers
        .get("content-type")
        .and_then(|h| h.to_str().ok())
        .map(|s| s.split(';').next().unwrap_or("").trim())
        .is_some_and(|s| s.eq_ignore_ascii_case("application/json") || (s.starts_with("application/") && s.ends_with("+json")))
}

fn wire_headers(headers: &HeaderMap) -> Headers {
    headers.iter().map(|(n, v)| (n.as_str().to_owned(), v.as_bytes().to_vec())).collect()
}

pub async fn dispatch(gw: Arc<Gateway>, request: Request) -> Result<Response, ApiError> {
    dispatch_inner(gw, request, true).await
}

pub(crate) async fn mcp_round(gw: Arc<Gateway>, request: Request) -> Result<Response, ApiError> {
    Box::pin(dispatch_inner(gw, request, false)).await
}

async fn dispatch_inner(gw: Arc<Gateway>, request: Request, incoming: bool) -> Result<Response, ApiError> {
    let scope = gw.keys.authenticate(request.headers())?;
    let path = request.uri().path().to_string();
    let method = request.method().clone();
    if method == Method::GET && (path == "/v1/models" || path.starts_with("/v1/models/")) {
        return crate::models::response(&gw.config, request.uri(), request.headers());
    }
    if path == "/status" && method == Method::GET {
        let permit = gw.requests.clone().try_acquire_owned().map_err(|_| failure(503, "global request limit reached"))?;
        // The status ask is its own channel; its payload is empty.
        let answer = answer::open(&gw.fanout).await?;
        let sent = gw.producer.send(Envelope::claimable(answer.channel, STATUS, Bytes::new())).await.map_err(|e| failure(503, format!("event servers unavailable: {e}")))?;
        let guard = CancelGuard::new(gw.producer.clone(), answer.channel, Some(sent));
        return answer::answer(answer, guard, permit, Extra { issued_session: None }, answer::Limits::of(&gw.config.events)).await;
    }
    let ep = endpoint(&method, &path, request.headers())?;
    let request_permit = incoming.then(|| gw.requests.clone().try_acquire_owned().map_err(|_| failure(503, "global request limit reached"))).transpose()?;
    let raw = match header(request.headers(), "x-apibond-raw")?.as_deref() {
        None | Some("false") => false,
        Some("true") => true,
        _ => return Err(failure(400, "x-apibond-raw must be true or false")),
    };
    if raw && !ep.raw_allowed {
        return Err(failure(400, "raw mode is only available for Chat/Messages creation"));
    }
    let header_model = header(request.headers(), "x-apibond-model")?;
    let explicit = header(request.headers(), "x-apibond-backend")?;
    let header_session = session::from_headers(request.headers())?;
    let path_query = request.uri().path_and_query().map(|s| s.as_str()).unwrap_or(&path).to_string();
    let (parts, body) = request.into_parts();
    let content_length = parts.headers.get("content-length").map(|v| v.to_str().ok().and_then(|s| s.parse::<usize>().ok()).ok_or_else(|| failure(400, "invalid Content-Length"))).transpose()?;
    let sink = Parts { producer: &gw.producer, inline_max: gw.config.events.inline_body_bytes, part_bytes: gw.config.events.part_bytes };
    let mut meta = Metadata::default();
    let mut body_budget = None;
    let mut inspected_body = None;
    let mut original_body = Some(body);
    let boundary = if ep.upload {
        Some(parts.headers.get("content-type").and_then(|v| v.to_str().ok()).and_then(multipart::boundary).ok_or_else(|| failure(415, "file upload requires multipart/form-data with boundary"))?)
    } else {
        None
    };
    if (ep.json && !raw) || ep.multipart_model {
        if !ep.multipart_model && !json_type(&parts.headers) {
            return Err(failure(415, "inspected requests require application/json"));
        }
        if parts.headers.get("content-encoding").is_some_and(|v| v != "identity") {
            return Err(failure(415, "compressed inspected JSON is not supported; send identity encoding"));
        }
        let limit = if ep.multipart_model { gw.config.limits.max_upload_bytes.min(gw.config.limits.buffered_json_budget_bytes / 2) } else { gw.config.limits.max_json_bytes };
        if content_length.is_some_and(|n| n > limit) {
            return Err(failure(413, "JSON request exceeds byte limit"));
        }
        let reserve = content_length.unwrap_or(limit).max(1).checked_mul(2).ok_or_else(|| failure(413, "body budget overflow"))?;
        let mut budget = gw.buffer.clone().try_acquire_many_owned(reserve as u32).map_err(|_| failure(503, "buffered JSON memory budget exhausted"))?;
        let (pieces, total) = accept::collect_json(original_body.take().unwrap_or_default(), limit, gw.config.transport.json_body_idle_timeout_ms).await?;
        let retained = (total.max(1) * 2) as u32;
        if budget.num_permits() > retained as usize {
            let release = budget.num_permits() - retained as usize;
            drop(budget.split(release));
        }
        let fallback = gw.config.routing.user_id_fallback;
        let batch = path == "/v1/messages/batches";
        let inspect = move || {
            let data = accept::assemble(pieces, total);
            let inspected = match boundary {
                Some(boundary) => multipart::model(&data, &boundary).map(|model| {
                    let mut meta = Metadata::default();
                    if let Some((model, span)) = model {
                        meta.model = Some(model.to_owned());
                        meta.model_span = Some(span);
                    }
                    meta
                }),
                None if batch => inspect::inspect_batch(&data),
                None if ep.api == Api::Embeddings => inspect::inspect_embeddings(&data, fallback),
                None => inspect::inspect(&data, fallback),
            };
            (inspected, data)
        };
        let (inspected, data) = if total >= 1024 * 1024 { tokio::task::spawn_blocking(inspect).await.map_err(|_| failure(500, "request inspection worker failed"))? } else { inspect() };
        meta = inspected.map_err(|e| failure(400, e))?;
        if meta.model.is_none() && !ep.model_optional {
            return Err(failure(400, "inspected creation requires a public model in JSON"));
        }
        body_budget = Some(budget);
        inspected_body = Some(data);
    }
    match path.as_str() {
        "/v1/audio/transcriptions" | "/v1/audio/translations" => meta.requires(Capability::AudioInput),
        "/v1/audio/speech" => meta.requires(Capability::AudioOutput),
        "/v1/images/generations" => meta.requires(Capability::ImageOutput),
        "/v1/images/edits" | "/v1/images/variations" => {
            meta.requires(Capability::ImageInput);
            meta.requires(Capability::ImageOutput);
        }
        _ => {}
    }
    for model in &meta.batch_models {
        if !gw.config.models.contains_key(&model.alias) {
            return Err(failure(404, "unknown public model in batch"));
        }
    }
    if let (Some(h), Some(b)) = (&header_model, &meta.model)
        && h != b
    {
        return Err(failure(400, "header model conflicts with JSON model"));
    }
    let resource = if ep.opaque_url { Some(resource_id(&path)?) } else { None };
    let alias = header_model.or(meta.model.clone());
    match &alias {
        Some(alias) => {
            let model = gw.config.models.get(alias).ok_or_else(|| failure(404, "unknown public model"))?;
            if raw && !model.allow_raw {
                return Err(failure(400, "raw mode is not enabled for this model"));
            }
        }
        None if !ep.model_optional => {
            return Err(failure(400, "supply a public model (x-apibond-model for files and unknown resource URLs)"));
        }
        None => {}
    }
    if raw && !json_type(&parts.headers) {
        return Err(failure(415, "raw mode requires JSON content type"));
    }
    let (session, issued) = match header_session.or(meta.session.clone()) {
        Some(session) => (session, None),
        None => {
            let session = session::issue();
            (session.clone(), Some(session))
        }
    };
    if incoming && !raw && method == Method::POST
        && let (Some(profiles), Some(protocol), Some(alias)) = (&gw.mcp, Protocol::for_path(&path), alias.as_deref())
        && let Some(profile) = profiles.get(alias)?
    {
        let request = ManagedRequest {
            protocol, profile, parts, data: inspected_body.expect("MCP endpoints use inspected JSON"), session, issued,
            permit: request_permit.expect("incoming request has a permit"), input_budget: body_budget,
        };
        return request.run(gw).await;
    }
    let accepted = match inspected_body {
        Some(data) => sink.place(data).await?,
        None => {
            let limit = if ep.upload { gw.config.limits.max_upload_bytes } else { gw.config.limits.max_json_bytes };
            if content_length.is_some_and(|n| n > limit) {
                return Err(failure(413, "request exceeds streaming byte limit"));
            }
            sink.read_other(original_body.take().unwrap_or_default(), limit, content_length).await?
        }
    };
    let (body_ref, inline) = match accepted {
        Accepted::Inline(bytes) => (BodyRef::Inline, bytes),
        Accepted::Series { id, count, len } => (BodyRef::Series { id, count, len }, Bytes::new()),
    };
    let answer = answer::open(&gw.fanout).await?;
    let head = CallHead {
        method: method.as_str().to_owned(),
        path_query,
        api: ep.api,
        observe: ep.observe && (path != "/v1/chat/completions" || raw || meta.store || meta.capabilities.contains(&Capability::AudioOutput)),
        raw,
        resource,
        scope: auth::hex(&scope),
        alias,
        session: Some(session),
        explicit,
        previous: meta.previous,
        files: meta.files,
        untracked_state: meta.untracked_state,
        state: meta.state,
        capabilities: meta.capabilities,
        batch_models: meta.batch_models,
        model_optional: ep.model_optional,
        multipart_model: ep.multipart_model,
        answer_runs: true,
        model_span: meta.model_span.map(|r| (r.start, r.end)),
        body: body_ref,
        deadline_ms: gw.config.events.call_deadline_ms,
    };
    let payload = head.encode(&wire_headers(&clean_headers(&parts.headers, true)), &inline);
    drop(inline);
    let sent = gw.producer.send(Envelope::claimable(answer.channel, CALL, payload)).await.map_err(|e| failure(503, format!("event servers unavailable: {e}")))?;
    // The body is in the event now: its admission bytes are free (the original
    // released them once the upstream request was sent).
    drop(body_budget);
    let guard = CancelGuard::new(gw.producer.clone(), answer.channel, Some(sent));
    answer::answer(answer, guard, request_permit, Extra { issued_session: issued }, answer::Limits::of(&gw.config.events)).await
}
