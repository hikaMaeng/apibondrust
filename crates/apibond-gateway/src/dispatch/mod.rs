//! One HTTP request to one call event (the original `dispatch`, HTTP half).
//!
//! Authentication precedes body reads. Large bodies can stage incomplete
//! PART series while arriving. Full validation precedes the last PART.
//! Eligible LAN routes can overlap transfer up to the last part.

mod music;
mod pipeline;

use crate::Gateway;
use crate::accept::{self, Accepted, Parts, Pending};
use crate::answer::{self, CancelGuard, Extra};
use crate::auth;
use crate::endpoint::{endpoint, resource_id};
use crate::errors::{ApiError, failure};
use crate::lm_studio;
use crate::mcp::{ManagedRequest, Protocol};
use crate::session::{self, header};
use crate::telemetry::Observation;
use crate::tokens::Access;
use apibond_config::{AUTO_MODEL, Api, Capability};
use apibond_native::headers::clean_headers;
use apibond_native::inspect::{self, Metadata};
use apibond_native::multipart;
use apibond_wire::names::{CALL, SPEECH_CONTROL, STATUS};
use apibond_wire::{BodyRef, CallHead, Headers, modu};
use axum::extract::Request;
use axum::http::{HeaderMap, Method};
use axum::response::Response;
use bytes::Bytes;
use ruvent_contract::Envelope;
use std::sync::Arc;

fn json_type(headers: &HeaderMap) -> bool {
    headers
        .get("content-type")
        .and_then(|h| h.to_str().ok())
        .map(|s| s.split(';').next().unwrap_or("").trim())
        .is_some_and(|s| s.eq_ignore_ascii_case("application/json") || (s.starts_with("application/") && s.ends_with("+json")))
}

fn wire_headers(headers: &HeaderMap) -> Headers {
    headers.iter().filter(|(_, value)| !value.to_str().is_ok_and(crate::tokens::is_managed_secret)).map(|(name, value)| (name.as_str().to_owned(), value.as_bytes().to_vec())).collect()
}

pub async fn dispatch(gw: Arc<Gateway>, mut request: Request) -> Result<Response, ApiError> {
    let access = gw.tokens.authenticate(&mut request, |headers| gw.keys.authenticate(headers))?;
    let id = access.token_id();
    let mut observation = if request.method() == Method::POST || id.is_some() { gw.telemetry.observe(id) } else { None };
    let result = dispatch_inner(gw, request, &access, true, observation.as_mut()).await;
    match observation {
        Some(observation) => observation.relay(result),
        None => result,
    }
}

pub(crate) async fn mcp_round(gw: Arc<Gateway>, request: Request, access: &Access) -> Result<Response, ApiError> {
    Box::pin(dispatch_inner(gw, request, access, false, None)).await
}

pub(crate) async fn status(gw: &Gateway) -> Result<Response, ApiError> {
    let permit = gw.requests.clone().try_acquire_owned().map_err(|_| failure(503, "global request limit reached"))?;
    let answer = answer::open(&gw.fanout).await?;
    let sent = gw.producer.send(Envelope::claimable(answer.channel, STATUS, Bytes::new())).await.map_err(|e| failure(503, format!("event servers unavailable: {e}")))?;
    let guard = CancelGuard::new(gw.producer.clone(), answer.channel, Some(sent));
    answer::answer(answer, guard, permit, Extra { issued_session: None }, answer::Limits::of(&gw.config.events)).await
}

async fn dispatch_inner(gw: Arc<Gateway>, request: Request, access: &Access, incoming: bool, mut observation: Option<&mut Observation>) -> Result<Response, ApiError> {
    let path = request.uri().path().to_string();
    let method = request.method().clone();
    let chat = incoming && method == Method::POST && path == pipeline::CHAT && request.uri().query().is_none();
    let mode = match header(request.headers(), "x-apibond-pipeline")?.as_deref() {
        None if chat => pipeline::Mode::Automatic,
        None | Some("false") => pipeline::Mode::Disabled,
        Some("true") if chat => pipeline::Mode::Required,
        Some("true") => return Err(failure(400, "pipelining requires POST /v1/chat/completions without a query")),
        _ => return Err(failure(400, "x-apibond-pipeline must be true or false")),
    };
    if method == Method::GET && (path == "/v1/models" || path.starts_with("/v1/models/")) {
        return crate::models::filtered_response(&gw.config, request.uri(), request.headers(), |model| access.allows(model, &gw.config));
    }
    if path == "/status" && method == Method::GET {
        return status(&gw).await;
    }
    if method == Method::POST && matches!(path.as_str(), "/v1/systemone" | "/v1/decisions") {
        let decisions = gw.decisions.as_ref().ok_or_else(|| failure(404, "decision API is not configured"))?;
        if let Some(config) = &gw.config.decisions {
            access.require(&config.model, &gw.config)?;
        }
        if !json_type(request.headers()) || request.headers().get("content-encoding").is_some_and(|value| value != "identity") {
            return Err(failure(415, "decision requests require uncompressed JSON"));
        }
        let _permit = gw.requests.clone().try_acquire_owned().map_err(|_| failure(503, "global request limit reached"))?;
        let limit = decisions.max_input_bytes().min(gw.config.limits.max_json_bytes);
        let _budget = gw.buffer.clone().try_acquire_many_owned((2 * limit) as u32).map_err(|_| failure(503, "buffered JSON memory budget exhausted"))?;
        let (pieces, total) = accept::collect_json(request.into_body(), limit, gw.config.transport.json_body_idle_timeout_ms).await?;
        return decisions.forward(&path, accept::assemble(pieces, total)).await;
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
    if raw && mode == pipeline::Mode::Required {
        return Err(failure(400, "pipelining requires inspected JSON"));
    }
    if raw && access.restricted(&gw.config) {
        return Err(failure(403, "raw requests require a token with all models enabled"));
    }
    let header_model = header(request.headers(), "x-apibond-model")?;
    let explicit = header(request.headers(), "x-apibond-backend")?;
    let header_session = session::from_headers(request.headers())?;
    let path_query = if ep.api == Api::Music { music::upstream(&request)? } else { request.uri().path_and_query().map(|s| s.as_str()).unwrap_or(&path).to_string() };
    let (parts, body) = request.into_parts();
    let content_length = parts.headers.get("content-length").map(|v| v.to_str().ok().and_then(|s| s.parse::<usize>().ok()).ok_or_else(|| failure(400, "invalid Content-Length"))).transpose()?;
    let mut meta = Metadata::default();
    let mut body_budget = None;
    let mut inspected_body = None;
    let mut prefetch = None;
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
        let limit = if ep.api == Api::Music {
            gw.config.limits.max_json_bytes.min(65536)
        } else if ep.multipart_model {
            gw.config.limits.max_upload_bytes.min(gw.config.limits.buffered_json_budget_bytes / 2)
        } else {
            gw.config.limits.max_json_bytes
        };
        if content_length.is_some_and(|n| n > limit) {
            return Err(failure(413, "JSON request exceeds byte limit"));
        }
        let reserve = content_length.unwrap_or(limit).max(1).checked_mul(2).ok_or_else(|| failure(413, "body budget overflow"))?;
        let mut budget = gw.buffer.clone().try_acquire_many_owned(reserve as u32).map_err(|_| failure(503, "buffered JSON memory budget exhausted"))?;
        let body = original_body.take().unwrap_or_default();
        let idle_ms = gw.config.transport.json_body_idle_timeout_ms;
        let mut upload = None;
        let candidate = pipeline::Candidate { mode, access, headers: &parts.headers, alias: header_model.as_deref(), backend: explicit.as_deref(), session: header_session.as_deref() };
        let early = match mode {
            pipeline::Mode::Disabled => false,
            pipeline::Mode::Automatic => candidate.eligible(&gw, content_length).is_ok(),
            pipeline::Mode::Required => {
                candidate.eligible(&gw, content_length)?;
                true
            }
        };
        let (pieces, total) = if let Some(len) = content_length {
            let events = &gw.config.events;
            // Music rewrites the request. Restricted tokens require the model
            // check first. Control requests must keep their dedicated lane.
            if len > events.inline_body_bytes.max(events.part_bytes) && ep.api != Api::Music && !ep.opaque_url && !access.restricted(&gw.config) {
                prefetch = Some(Pending::deferred(&gw, len)?);
            }
            let data = if early {
                let collect = candidate.collect(&gw, body, len, prefetch.as_mut().expect("eligible multi-part request"));
                let (data, pending) = tokio::time::timeout(answer::Limits::of(&gw.config.events).start, collect).await.map_err(|_| failure(408, "pipeline upload deadline elapsed"))??;
                upload = pending;
                data
            } else {
                accept::collect_known(body, len, idle_ms, prefetch.as_mut()).await?
            };
            (vec![data], len)
        } else {
            accept::collect_json(body, limit, idle_ms).await?
        };
        let retained = (total.max(1) * 2) as u32;
        if budget.num_permits() > retained as usize {
            let release = budget.num_permits() - retained as usize;
            drop(budget.split(release));
        }
        let fallback = gw.config.routing.user_id_fallback;
        let batch = path == "/v1/messages/batches";
        let inspect = move || {
            let data = accept::assemble(pieces, total);
            if ep.api == Api::Music {
                let (meta, data) = music::create(data);
                return (meta, data, budget);
            }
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
            (inspected, data, budget)
        };
        // A cancelled request cannot release admission while the blocking
        // inspector still owns the buffer.
        let (inspected, data, budget) = if total >= 1024 * 1024 { tokio::task::spawn_blocking(inspect).await.map_err(|_| failure(500, "request inspection worker failed"))? } else { inspect() };
        meta = inspected.map_err(|e| failure(400, e))?;
        if meta.model.is_none() && !ep.model_optional {
            return Err(failure(400, if ep.multipart_model { "multipart request requires a public model field" } else { "inspected creation requires a public model in JSON" }));
        }
        if let Some(upload) = upload {
            // Only the uncommitted prefix may be abandoned. Keep all original
            // headers and metadata for normal routing, with a fresh series ID.
            let series = prefetch.take().expect("registered upload has a series");
            match upload.matches(&gw, &meta) {
                Ok(()) => {
                    if let Some(observation) = observation {
                        observation.model(meta.model.as_deref().expect("verified model"), pipeline::CHAT, meta.single_completion);
                    }
                    let (answer, guard, extra, limits) = upload.finish(&gw, series, &data).await?;
                    drop(data);
                    drop(budget);
                    return answer::answer(answer, guard, request_permit, extra, limits).await;
                }
                Err(error) if mode == pipeline::Mode::Required => return Err(error),
                Err(_) => {}
            }
        }
        body_budget = Some(budget);
        inspected_body = Some(data);
    }
    match path.as_str() {
        "/v1/audio/transcriptions" | "/v1/audio/translations" => meta.requires(Capability::AudioInput),
        _ if matches!(ep.api, Api::Speech | Api::Music) || path == "/v1/audio/speech" => meta.requires(Capability::AudioOutput),
        "/v1/images/generations" => meta.requires(Capability::ImageOutput),
        "/v1/images/edits" | "/v1/images/variations" => {
            meta.requires(Capability::ImageInput);
            meta.requires(Capability::ImageOutput);
        }
        _ => {}
    }
    for model in &meta.batch_models {
        access.require(&model.alias, &gw.config)?;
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
        Some(alias) => access.require(alias, &gw.config)?,
        None if access.restricted(&gw.config) => return Err(failure(403, "this token requires an explicit public model")),
        None => {}
    }
    let specialized_api = match path.as_str() {
        "/v1/audio/speech" => Some(Api::Speech),
        "/v1/audio/transcriptions" => Some(Api::Transcriptions),
        "/v1/images/generations" => Some(Api::Images),
        _ => None,
    };
    let api = if let (Some(wanted), Some(model)) = (specialized_api, alias.as_ref().and_then(|id| gw.config.models.get(id))) {
        let serves = |api| model.backends.iter().any(|binding| gw.config.backends[&binding.backend].apis.contains(&api));
        if serves(wanted) {
            wanted
        } else if !serves(ep.api) && (serves(Api::Speech) || serves(Api::Transcriptions)) {
            return Err(failure(400, "the selected audio model does not serve this endpoint"));
        } else {
            ep.api
        }
    } else {
        ep.api
    };
    let speech_control = api == Api::Speech && resource.is_some();
    let auto = gw.config.routing.auto.as_ref().filter(|_| alias.as_deref() == Some(AUTO_MODEL));
    match &alias {
        Some(_) if auto.is_some() => {
            if method != Method::POST
                || path != "/v1/chat/completions"
                || raw
                || explicit.is_some()
                || meta.model_span.is_none()
                || meta.store
                || meta.previous.is_some()
                || !meta.state.is_empty()
                || !meta.files.is_empty()
                || meta.untracked_state
                || !meta.capabilities.is_empty()
            {
                return Err(failure(400, "auto requires a stateless text Chat Completions request with the model in the JSON body"));
            }
        }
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
    if method == Method::POST
        && resource.is_none()
        && path != "/v1/messages/batches"
        && let (Some(observation), Some(model)) = (observation.as_deref_mut(), alias.as_deref())
    {
        observation.model(model, &path, meta.single_completion);
    }
    let auto_score_bps = if auto.is_some() {
        let body = inspected_body.as_ref().ok_or_else(|| failure(400, "auto requires an inspected JSON body"))?;
        if let Some(classifier) = &gw.classifier {
            classifier.classify(body).await?
        } else {
            let lm = gw.config.auto_lm_studio().expect("validated auto model configuration");
            let _ = lm_studio::state(body, lm.max_input_bytes)?;
            None
        }
    } else {
        None
    };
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
    if incoming
        && !raw
        && method == Method::POST
        && let (Some(profiles), Some(protocol), Some(alias)) = (&gw.mcp, Protocol::for_path(&path), alias.as_deref())
        && let Some(profile) = profiles.get(alias)?
    {
        // Hosted tools replace the original body with independent rounds.
        drop(prefetch);
        if let Some(observation) = observation {
            observation.hosted_tools();
        }
        let request = ManagedRequest {
            protocol,
            profile,
            parts,
            data: inspected_body.expect("MCP endpoints use inspected JSON"),
            session,
            issued,
            permit: request_permit.expect("incoming request has a permit"),
            input_budget: body_budget,
        };
        return request.run(gw, access).await;
    }
    let lease = if let Some(series) = &mut prefetch {
        series.take_lease()
    } else if speech_control {
        None
    } else {
        gw.pool.acquire().await
    };
    let producer = lease.as_ref().map_or(&gw.producer, apibond_pool::Lease::producer).clone();
    let sink = Parts { producer: &producer, events: &gw.config.events };
    let accepted = match inspected_body {
        Some(data) => match prefetch {
            Some(series) => series.finish(&data).await?,
            None => sink.place(data).await?,
        },
        None => {
            let limit = if ep.upload { gw.config.limits.max_upload_bytes } else { gw.config.limits.max_json_bytes };
            if content_length.is_some_and(|n| n > limit) {
                return Err(failure(413, "request exceeds streaming byte limit"));
            }
            sink.read_other(original_body.take().unwrap_or_default(), limit, content_length).await?
        }
    };
    let (body_ref, inline, pending_series) = match accepted {
        Accepted::Inline(bytes) => (BodyRef::Inline, bytes, None),
        Accepted::Series(series) => (series.body_ref(), Bytes::new(), Some(series)),
    };
    let answer = answer::open_on(&gw.fanout, lease).await?;
    let head = CallHead {
        method: method.as_str().to_owned(),
        path_query,
        api,
        observe: ep.observe && (path != "/v1/chat/completions" || raw || meta.store || meta.capabilities.contains(&Capability::AudioOutput)),
        raw,
        resource,
        scope: auth::hex(&access.scope),
        alias,
        auto_score_bps,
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
    let mut headers = wire_headers(&clean_headers(&parts.headers, true));
    if head.method == "POST" && head.path_query == "/v1/chat/completions" {
        let mut tokens = parts.headers.get_all(modu::TOKEN).iter();
        if let Some(token) = tokens.next()
            && tokens.next().is_none()
            && !token.is_empty()
        {
            headers.push((modu::PROOF.into(), modu::sign(token.as_bytes(), answer.channel.0)));
        }
    }
    let payload = head.encode(&headers, &inline);
    drop(inline);
    let event_type = if speech_control { SPEECH_CONTROL } else { CALL };
    let sent = producer.send(Envelope::claimable(answer.channel, event_type, payload)).await.map_err(|e| failure(503, format!("event servers unavailable: {e}")))?;
    // The body is in the event now: its admission bytes are free (the original
    // released them once the upstream request was sent).
    drop(body_budget);
    let guard = CancelGuard::new(producer, answer.channel, Some(sent)).with_series(pending_series);
    answer::answer(answer, guard, request_permit, Extra { issued_session: issued }, answer::Limits::of(&gw.config.events)).await
}
