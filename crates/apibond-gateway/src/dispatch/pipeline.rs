//! The trusted caller fixes a stateless Chat route before uploading. A
//! backend may see an incomplete prefix. Neither a complete JSON object
//! nor the last HTTP body part can leave before normal JSON inspection.
use super::*;
use apibond_config::AuthScheme;
use axum::body::Body;
use tokio::sync::OwnedSemaphorePermit;
use tokio::time::Instant;

pub(super) const CHAT: &str = "/v1/chat/completions";

pub(super) struct Route {
    alias: String,
    backend: String,
    session: String,
    scope: String,
    headers: Headers,
    len: usize,
    capabilities: Vec<Capability>,
}

fn check_profile(gw: &Gateway, alias: &str) -> Result<(), ApiError> {
    if let Some(profiles) = &gw.mcp
        && profiles.get(alias)?.is_some()
    {
        return Err(failure(400, "hosted tools cannot use pipelining"));
    }
    Ok(())
}

impl Route {
    pub(super) fn check(gw: &Gateway, access: &Access, headers: &HeaderMap, alias: Option<String>, backend: Option<String>, session: Option<String>, len: Option<usize>) -> Result<Self, ApiError> {
        if !access.lan || access.restricted(&gw.config) {
            return Err(failure(403, "pipelining requires an unrestricted LAN request"));
        }
        let (Some(alias), Some(backend), Some(session), Some(len)) = (alias, backend, session, len) else {
            return Err(failure(400, "pipelining requires model, backend, session and Content-Length headers"));
        };
        if len <= gw.config.events.inline_body_bytes.max(gw.config.events.part_bytes) {
            return Err(failure(400, "pipelining requires a multi-part body"));
        }
        if alias == AUTO_MODEL || headers.contains_key(modu::TOKEN) || headers.get_all("content-type").iter().count() != 1 || headers.get_all("content-encoding").iter().count() > 1 {
            return Err(failure(400, "pipelining requires an unambiguous fixed JSON route"));
        }
        access.require(&alias, &gw.config)?;
        check_profile(gw, &alias)?;
        let model = gw.config.models.get(&alias).ok_or_else(|| failure(404, "unknown public model"))?;
        let binding = model.backends.iter().find(|b| b.backend == backend).ok_or_else(|| failure(400, "backend is not bound to this public model"))?;
        let selected = &gw.config.backends[&backend];
        if !selected.apis.contains(&Api::Openai) || selected.auth.scheme == AuthScheme::ModuToken {
            return Err(failure(400, "backend does not support pipelined chat"));
        }
        // Ask the worker to enforce the full capability set up front, so
        // a routing reload cannot widen the permitted final body.
        let mut capabilities = Vec::new();
        if binding.capabilities.as_ref().is_none_or(|c| c.contains(&Capability::ImageInput)) {
            capabilities.push(Capability::ImageInput);
        }
        Ok(Self { alias, backend, session, scope: auth::hex(&access.scope), headers: wire_headers(&clean_headers(headers, true)), len, capabilities })
    }

    async fn register(&self, gw: &Gateway, series: &mut Pending, span: (usize, usize)) -> Result<(answer::Answer, CancelGuard), ApiError> {
        let lease = series.take_lease();
        let producer = lease.as_ref().map_or(&gw.producer, apibond_pool::Lease::producer).clone();
        let answer = answer::open_on(&gw.fanout, lease).await?;
        let head = CallHead {
            method: "POST".into(),
            path_query: CHAT.into(),
            api: Api::Openai,
            observe: false,
            raw: false,
            resource: None,
            scope: self.scope.clone(),
            alias: Some(self.alias.clone()),
            auto_score_bps: None,
            session: Some(self.session.clone()),
            explicit: Some(self.backend.clone()),
            previous: None,
            files: vec![],
            untracked_state: false,
            state: vec![],
            capabilities: self.capabilities.clone(),
            batch_models: vec![],
            model_optional: false,
            multipart_model: false,
            answer_runs: true,
            model_span: Some(span),
            body: series.streaming_ref(),
            deadline_ms: gw.config.events.call_deadline_ms,
        };
        let payload = head.encode(&self.headers, &[]);
        let sent = producer.send(Envelope::claimable(answer.channel, CALL, payload)).await.map_err(|e| failure(503, format!("event servers unavailable: {e}")))?;
        let guard = CancelGuard::new(producer, answer.channel, Some(sent));
        Ok((answer, guard))
    }

    async fn upload(&self, gw: &Gateway, body: Body, budget: OwnedSemaphorePermit, observation: Option<&mut Observation>) -> Result<(answer::Answer, CancelGuard), ApiError> {
        let mut series = Pending::deferred(gw, self.len)?;
        let part = gw.config.events.part_bytes;
        let mut scanned = 0;
        let mut prefix = Prefix::default();
        let mut call = None;
        let mut input = accept::Known::new(body, self.len, gw.config.transport.json_body_idle_timeout_ms);
        while let Some(data) = input.next().await? {
            while scanned + part < self.len && scanned + part <= data.len() {
                let next = &data[scanned..scanned + part];
                prefix.check(next)?;
                if scanned == 0 {
                    let span = model_span(next, &self.alias).ok_or_else(|| failure(400, "first part must start with the declared model field"))?;
                    series.send(next).await?;
                    call = Some((span, self.register(gw, &mut series, span).await?));
                } else {
                    series.send(next).await?;
                }
                scanned += part;
            }
        }
        let data = input.finish()?;
        let (span, (answer, guard)) = call.ok_or_else(|| failure(400, "missing initial body part"))?;
        let fallback = gw.config.routing.user_id_fallback;
        let (inspected, data, _budget) = tokio::task::spawn_blocking(move || (inspect::inspect(&data, fallback), data, budget)).await.map_err(|_| failure(500, "request inspection worker failed"))?;
        let meta = inspected.map_err(|e| failure(400, e))?;
        if meta.model.as_ref() != Some(&self.alias)
            || meta.model_span != Some(span.0..span.1)
            || meta.session.as_ref().is_some_and(|s| s != &self.session)
            || meta.store
            || meta.previous.is_some()
            || meta.untracked_state
            || !meta.files.is_empty()
            || !meta.state.is_empty()
            || !meta.batch_models.is_empty()
            || !meta.capabilities.iter().all(|c| self.capabilities.contains(c))
        {
            return Err(failure(400, "request conflicts with the fixed stateless pipeline route"));
        }
        check_profile(gw, &self.alias)?;
        if let Some(observation) = observation {
            observation.model(&self.alias, CHAT, meta.single_completion);
        }
        // Preserve the registered series ID even after a long upload. An
        // expired series must fail, since the worker has read its prefix.
        series.send(&data[scanned..]).await?;
        Ok((answer, guard.with_series(Some(series))))
    }

    pub(super) async fn relay(self, gw: &Gateway, body: Body, budget: OwnedSemaphorePermit, permit: OwnedSemaphorePermit, observation: Option<&mut Observation>) -> Result<Response, ApiError> {
        let mut limits = answer::Limits::of(&gw.config.events);
        let start = Instant::now();
        let (answer, guard) = tokio::time::timeout(limits.start, self.upload(gw, body, budget, observation)).await.map_err(|_| failure(408, "pipeline upload deadline elapsed"))??;
        limits.start = limits.start.saturating_sub(start.elapsed());
        answer::answer(answer, guard, permit, Extra { issued_session: None }, limits).await
    }
}

fn model_span(first: &[u8], alias: &str) -> Option<(usize, usize)> {
    fn trim(bytes: &[u8]) -> &[u8] {
        let start = bytes.iter().take_while(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n')).count();
        &bytes[start..]
    }
    let fields = trim(first).strip_prefix(b"{")?;
    let value = trim(trim(trim(fields).strip_prefix(b"\"model\"")?).strip_prefix(b":")?);
    let encoded = serde_json::to_vec(alias).ok()?;
    let rest = value.strip_prefix(encoded.as_slice())?;
    if !trim(rest).starts_with(b",") {
        return None;
    }
    Some((first.len() - value.len(), first.len() - rest.len()))
}

/// Keep the closing root brace out of every speculative part, including
/// when Content-Length covers trailing whitespace or another JSON value.
#[derive(Default)]
struct Prefix {
    objects: usize,
    quoted: bool,
    escape: bool,
}

impl Prefix {
    fn check(&mut self, mut bytes: &[u8]) -> Result<(), ApiError> {
        while !bytes.is_empty() {
            if self.escape {
                self.escape = false;
                bytes = &bytes[1..];
                continue;
            }
            let pos = if self.quoted { memchr::memchr2(b'"', b'\\', bytes) } else { memchr::memchr3(b'"', b'{', b'}', bytes) };
            let Some(i) = pos else { break };
            match bytes[i] {
                b'"' => self.quoted = !self.quoted,
                b'\\' => self.escape = true,
                b'{' => self.objects += 1,
                b'}' if self.objects <= 1 => return Err(failure(400, "pipelined JSON must close in the final body part")),
                b'}' => self.objects -= 1,
                _ => unreachable!(),
            }
            bytes = &bytes[i + 1..];
        }
        Ok(())
    }
}
