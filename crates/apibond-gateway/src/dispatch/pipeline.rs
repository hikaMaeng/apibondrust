//! Begin a tentative Chat upload only when routing can be determined from
//! the first part. Normal inspection still owns the decision to complete it.
use super::*;
use apibond_config::AuthScheme;
use axum::body::Body;
use tokio::time::Instant;

pub(super) const CHAT: &str = "/v1/chat/completions";

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Mode {
    Disabled,
    Automatic,
    Required,
}

pub(super) struct Candidate<'a> {
    pub mode: Mode,
    pub access: &'a Access,
    pub headers: &'a HeaderMap,
    pub alias: Option<&'a str>,
    pub backend: Option<&'a str>,
    pub session: Option<&'a str>,
}

struct Route {
    alias: String,
    backend: Option<String>,
    session: String,
    issued: bool,
    scope: String,
    headers: Headers,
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

impl Candidate<'_> {
    pub fn eligible(&self, gw: &Gateway, len: Option<usize>) -> Result<(), ApiError> {
        if !(self.access.lan || self.mode == Mode::Automatic && self.access.authenticated_proxy) {
            return Err(failure(403, "explicit pipelining requires a direct LAN request"));
        }
        if self.mode == Mode::Required && (self.alias.is_none() || self.backend.is_none() || self.session.is_none()) {
            return Err(failure(400, "pipelining requires model, backend, session and Content-Length headers"));
        }
        if len.is_none_or(|n| n <= gw.config.events.inline_body_bytes.max(gw.config.events.part_bytes)) {
            return Err(failure(400, "pipelining requires a multi-part body"));
        }
        if self.headers.contains_key(modu::TOKEN) || self.headers.get_all("content-type").iter().count() != 1 || self.headers.get_all("content-encoding").iter().count() > 1 {
            return Err(failure(400, "pipelining requires an unambiguous JSON route"));
        }
        Ok(())
    }

    fn route(&self, gw: &Gateway, first: &[u8]) -> Result<(Route, (usize, usize)), ApiError> {
        let (alias, span) = early_model(first, self.mode == Mode::Required).ok_or_else(|| failure(400, "missing early model field"))?;
        if alias == AUTO_MODEL || self.alias.is_some_and(|id| id != alias) {
            return Err(failure(400, "pipelining requires a matching fixed model"));
        }
        self.access.require(&alias, &gw.config)?;
        check_profile(gw, &alias)?;
        let model = gw.config.models.get(&alias).ok_or_else(|| failure(404, "unknown public model"))?;
        // Never choose a backend here. Every eligible binding must support the
        // same input set so the worker's normal balancing and pinning still apply.
        let mut images = None;
        let mut capabilities = if self.mode == Mode::Automatic { vec![Capability::Tools, Capability::StructuredOutput] } else { vec![] };
        for binding in model.backends.iter().filter(|b| self.backend.is_none_or(|id| id == b.backend)) {
            let selected = &gw.config.backends[&binding.backend];
            let supports = binding.capabilities.as_ref().is_none_or(|c| c.contains(&Capability::ImageInput));
            if !selected.apis.contains(&Api::Openai) || selected.auth.scheme == AuthScheme::ModuToken || images.is_some_and(|prev| prev != supports) {
                return Err(failure(400, "backend pool does not support pipelined chat"));
            }
            images = Some(supports);
            if let Some(allowed) = &binding.capabilities {
                capabilities.retain(|cap| allowed.contains(cap));
            }
        }
        if images.ok_or_else(|| failure(400, "backend is not bound to this public model"))? {
            capabilities.push(Capability::ImageInput);
        }
        let route = Route {
            alias,
            backend: self.backend.map(str::to_owned),
            session: self.session.map(str::to_owned).unwrap_or_else(session::issue),
            issued: self.session.is_none(),
            scope: auth::hex(&self.access.scope),
            headers: wire_headers(&clean_headers(self.headers, true)),
            capabilities,
        };
        Ok((route, span))
    }

    pub async fn collect(&self, gw: &Gateway, body: Body, len: usize, prefetch: &mut Option<Pending>) -> Result<(Bytes, Option<Upload>), ApiError> {
        let mut input = accept::Known::new(body, len, gw.config.transport.json_body_idle_timeout_ms);
        let mut prefix = Prefix::default();
        let part = gw.config.events.part_bytes;
        let mut sent = 0;
        let mut call = None;
        let mut ordinary = false;
        let mut hold = false;
        let deadline = Instant::now() + answer::Limits::of(&gw.config.events).start;
        while let Some(data) = input.next().await? {
            while !ordinary && !hold && sent + part < len && sent + part <= data.len() {
                let next = &data[sent..sent + part];
                if let Err(error) = prefix.check(next) {
                    if self.mode == Mode::Required {
                        return Err(error);
                    }
                    // Long trailing whitespace: withhold the whole closing part
                    // and all following parts until full validation.
                    hold = true;
                    break;
                }
                if sent == 0 {
                    let (route, span) = match self.route(gw, next) {
                        Ok(route) => route,
                        Err(error) if self.mode == Mode::Required => return Err(error),
                        Err(_) => {
                            ordinary = true;
                            break;
                        }
                    };
                    // Restricted tokens have no prefetch. Only start a series
                    // after route() authorizes the first top-level model.
                    let series = match prefetch {
                        Some(series) => series,
                        None => prefetch.insert(Pending::deferred(gw, len)?),
                    };
                    series.send(next).await?;
                    let (answer, guard) = route.register(gw, series, span).await?;
                    call = Some(Upload { route, span, answer, guard, deadline, sent: 0 });
                } else {
                    prefetch.as_mut().expect("registered upload has a series").send(next).await?;
                }
                sent += part;
            }
            if ordinary && let Some(series) = prefetch.as_mut() {
                series.stage(data).await?;
            }
        }
        if let Some(upload) = &mut call {
            upload.sent = sent;
        }
        Ok((input.finish()?, call))
    }
}

impl Route {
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
            explicit: self.backend.clone(),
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
}

pub(super) struct Upload {
    route: Route,
    span: (usize, usize),
    answer: answer::Answer,
    guard: CancelGuard,
    deadline: Instant,
    sent: usize,
}

impl Upload {
    pub fn matches(&self, gw: &Gateway, meta: &Metadata) -> Result<(), ApiError> {
        let route = &self.route;
        if meta.model.as_ref() != Some(&route.alias)
            || meta.model_span != Some(self.span.0..self.span.1)
            || meta.session.as_ref().is_some_and(|s| s != &route.session)
            || meta.store
            || meta.previous.is_some()
            || meta.untracked_state
            || !meta.files.is_empty()
            || !meta.state.is_empty()
            || !meta.batch_models.is_empty()
            || !meta.capabilities.iter().all(|c| route.capabilities.contains(c))
        {
            return Err(failure(400, "request conflicts with the fixed stateless pipeline route"));
        }
        check_profile(gw, &route.alias)
    }

    pub async fn finish(self, gw: &Gateway, mut series: Pending, data: &[u8]) -> Result<(answer::Answer, CancelGuard, Extra, answer::Limits), ApiError> {
        // Never replay a completed upload or change a registered series ID.
        tokio::time::timeout_at(self.deadline, async {
            for part in data[self.sent..].chunks(gw.config.events.part_bytes) {
                series.send(part).await?;
            }
            Ok::<_, ApiError>(())
        })
        .await
        .map_err(|_| failure(408, "pipeline upload deadline elapsed"))??;
        let mut limits = answer::Limits::of(&gw.config.events);
        limits.start = self.deadline.saturating_duration_since(Instant::now());
        let issued_session = self.route.issued.then_some(self.route.session);
        Ok((self.answer, self.guard.with_series(Some(series)), Extra { issued_session }, limits))
    }
}

fn early_model(first: &[u8], required: bool) -> Option<(String, (usize, usize))> {
    use serde_json::value::RawValue;
    fn trim(bytes: &[u8]) -> &[u8] {
        let start = bytes.iter().take_while(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n')).count();
        &bytes[start..]
    }
    // Only complete top-level fields count. Never search for a model string
    // inside a message. Borrow preceding values instead of building a DOM.
    let mut fields = trim(first).strip_prefix(b"{")?;
    loop {
        let key = trim(fields);
        let mut keys = serde_json::Deserializer::from_slice(key).into_iter::<String>();
        let name = keys.next()?.ok()?;
        let value = trim(trim(&key[keys.byte_offset()..]).strip_prefix(b":")?);
        let mut values = serde_json::Deserializer::from_slice(value).into_iter::<&RawValue>();
        let raw = values.next()?.ok()?;
        fields = trim(&value[values.byte_offset()..]).strip_prefix(b",")?;
        if name == "model" {
            let start = first.len() - value.len();
            return Some((serde_json::from_str(raw.get()).ok()?, (start, start + raw.get().len())));
        }
        if required || matches!(name.as_str(), "metadata" | "store" | "previous_response_id" | "conversation" | "container" | "skills" | "tools" | "functions") {
            return None;
        }
    }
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
