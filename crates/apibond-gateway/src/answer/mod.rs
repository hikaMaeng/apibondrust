//! Assembles each HTTP answer on its request channel. Fragment sequence and
//! terminal count determine when the proxy can write or finish the response.

use crate::errors::{ApiError, failure};
use apibond_config::Events;
use apibond_wire::names::{CANCEL, FRAGMENT, OUTCOME};
use apibond_wire::{Fragment, Headers, Outcome, ResponseHead};
use axum::body::Body;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::Response;
use bytes::Bytes;
use ruvent_client::producer::{Producer, Sent};
use ruvent_contract::{Channel, Envelope};
use ruvent_proxy::{Fanout, Member};
use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, mpsc};
use tokio::time::Instant;

/// How long the gateway waits for an answer.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub start: Duration,
    pub idle: Option<Duration>,
    backlog: usize,
    pending_bytes: usize,
}

impl Limits {
    pub fn of(events: &Events) -> Limits {
        Limits {
            start: Duration::from_millis(events.call_deadline_ms),
            idle: events.answer_idle_ms.map(Duration::from_millis),
            backlog: events.fragment_backlog,
            pending_bytes: events.fragment_bytes.saturating_mul(events.fragment_backlog).min(64 * 1024 * 1024),
        }
    }
}

/// One request's channel, subscribed. Dropping it lets the subscription go.
pub struct Answer {
    pub channel: Channel,
    _member: Member,
    _lease: Option<apibond_pool::Lease>,
    events: mpsc::Receiver<Arc<Envelope>>,
    run: Option<[u8; 16]>,
}

/// A fresh request channel, subscribed before the request is registered on it.
pub async fn open(fanout: &Fanout) -> Result<Answer, ApiError> {
    open_on(fanout, None).await
}

pub(crate) async fn open_on(base: &Fanout, lease: Option<apibond_pool::Lease>) -> Result<Answer, ApiError> {
    let fanout = lease.as_ref().and_then(apibond_pool::Lease::fanout).unwrap_or(base);
    let channel = Channel::new();
    let unavailable = |e: ruvent_proxy::SubscribeError| failure(503, format!("event servers unavailable: {e}"));
    let (member, events) = fanout.attach().await.map_err(unavailable)?;
    member.subscribe(channel).await.map_err(unavailable)?;
    Ok(Answer { channel, _member: member, _lease: lease, events, run: None })
}

/// What reading the request's channel gave.
enum Next {
    Fragment(Fragment),
    Outcome(Outcome),
    /// Not an answer event, or one that does not decode.
    Garbled,
    /// Nothing within the limit.
    Quiet,
    /// The member's stream ended: detached (the client fell `fragment_backlog` behind) or the fan-out stopped.
    Ended,
}

impl Answer {
    pub(crate) async fn control_reply(&mut self) -> Option<Bytes> {
        match self.next(None).await {
            Next::Outcome(Outcome::Status(body)) => Some(body),
            _ => None,
        }
    }

    async fn next(&mut self, limit: Option<Duration>) -> Next {
        let event = match limit {
            Some(limit) => match tokio::time::timeout(limit, self.events.recv()).await {
                Ok(event) => event,
                Err(_) => return Next::Quiet,
            },
            None => self.events.recv().await,
        };
        let Some(event) = event else { return Next::Ended };
        let Ok((run, payload)) = apibond_wire::answer_run(&event.payload) else { return Next::Garbled };
        if matches!(event.event_type, FRAGMENT | OUTCOME) && *self.run.get_or_insert(run) != run {
            return Next::Garbled;
        }
        match event.event_type {
            FRAGMENT => Fragment::decode(&payload).map_or(Next::Garbled, Next::Fragment),
            OUTCOME => Outcome::decode(&payload).map_or(Next::Garbled, Next::Outcome),
            _ => Next::Garbled,
        }
    }
}

/// Cancels its request if dropped before the answer ended: a cancel on the
/// request's channel for a worker that runs it, and the request's deletion
/// for a request still waiting (so it never runs).
pub struct CancelGuard {
    producer: Producer,
    channel: Channel,
    /// Where the request went and its id, for the deletion.
    request: Option<Sent>,
    /// A queued CALL can be deleted before a worker has taken its body.
    series: Option<crate::accept::Pending>,
    done: bool,
}

impl CancelGuard {
    pub fn new(producer: Producer, channel: Channel, request: Option<Sent>) -> Self {
        CancelGuard { producer, channel, request, series: None, done: false }
    }

    pub(crate) fn with_series(mut self, series: Option<crate::accept::Pending>) -> Self {
        self.series = series;
        self
    }

    pub fn finish(&mut self) {
        if let Some(series) = self.series.take() {
            series.commit();
        }
        self.done = true;
    }
}

impl Drop for CancelGuard {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let producer = self.producer.clone();
        let channel = self.channel;
        let request = self.request.take();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = producer.send(Envelope::dispatch(channel, CANCEL, Bytes::new())).await;
                if let Some(request) = request {
                    // The outcome goes to the request's channel, which nobody needs any more.
                    let _ = producer.delete(&request.server, request.id, channel, None).await;
                }
            });
        }
    }
}

/// What the response carries besides the relayed bytes.
pub struct Extra {
    pub issued_session: Option<String>,
}

fn header_map(headers: &Headers) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (name, value) in headers {
        if let (Ok(name), Ok(value)) = (HeaderName::from_bytes(name.as_bytes()), HeaderValue::from_bytes(value)) {
            map.append(name, value);
        }
    }
    map
}

fn head_response(head: &ResponseHead, headers: &Headers, extra: &Extra, body: Body) -> Result<Response, ApiError> {
    let mut map = header_map(headers);
    map.insert("x-apibond-backend", HeaderValue::from_str(&head.backend).map_err(|_| failure(500, "invalid configured backend ID header"))?);
    if let Some(session) = &extra.issued_session
        && let Ok(value) = HeaderValue::from_str(session)
    {
        map.insert("x-apibond-session-id", value);
    }
    let mut response = Response::new(body);
    *response.status_mut() = StatusCode::from_u16(head.status).map_err(|_| failure(502, "upstream answered an invalid status"))?;
    *response.headers_mut() = map;
    Ok(response)
}

const LOST: &str = "response fragments were missing or inconsistent";

#[derive(Default)]
struct Assembly {
    pending: BTreeMap<u32, Bytes>,
    bytes: usize,
    terminal: Option<Terminal>,
}

#[derive(PartialEq, Eq)]
struct Terminal {
    fragments: u32,
    error: Option<String>,
}

impl Assembly {
    fn insert(&mut self, seq: u32, bytes: Bytes, expected: u32, limits: Limits) -> Result<(), &'static str> {
        if seq == 0 || self.terminal.as_ref().is_some_and(|terminal| seq >= terminal.fragments) {
            return Err(LOST);
        }
        if seq < expected {
            return Ok(());
        }
        if let Some(previous) = self.pending.get(&seq) {
            return if previous == &bytes { Ok(()) } else { Err(LOST) };
        }
        if seq != expected && (self.pending.len() >= limits.backlog || self.bytes.saturating_add(bytes.len()) > limits.pending_bytes) {
            return Err("out-of-order response exceeded the gateway buffer");
        }
        self.bytes += bytes.len();
        self.pending.insert(seq, bytes);
        Ok(())
    }

    fn take(&mut self, seq: u32) -> Option<Bytes> {
        let bytes = self.pending.remove(&seq)?;
        self.bytes -= bytes.len();
        Some(bytes)
    }

    fn set_terminal(&mut self, fragments: u32, error: Option<String>, expected: u32) -> Result<(), &'static str> {
        let terminal = Terminal { fragments, error };
        if fragments < expected || self.terminal.as_ref().is_some_and(|previous| previous != &terminal) || self.pending.last_key_value().is_some_and(|(&seq, _)| seq >= fragments) {
            return Err(LOST);
        }
        self.terminal = Some(terminal);
        Ok(())
    }
}

/// The answer as an HTTP response.
pub async fn answer(mut answer: Answer, mut guard: CancelGuard, permit: impl Into<Option<OwnedSemaphorePermit>>, extra: Extra, limits: Limits) -> Result<Response, ApiError> {
    let permit = permit.into();
    let deadline = Instant::now() + limits.start;
    let mut parts = Assembly::default();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(failure(504, "no answer within the call deadline"));
        }
        match answer.next(Some(remaining)).await {
            Next::Quiet => return Err(failure(504, "no answer within the call deadline")),
            Next::Ended | Next::Garbled => return Err(failure(502, LOST)),
            Next::Fragment(Fragment::Body { seq, bytes }) => parts.insert(seq, bytes, 0, limits).map_err(|message| failure(502, message))?,
            Next::Outcome(Outcome::End { fragments }) => parts.set_terminal(fragments, None, 1).map_err(|message| failure(502, message))?,
            Next::Fragment(Fragment::Head { seq: 0, head, headers }) => {
                let body = Body::from_stream(body_stream(answer, guard, permit, limits, parts, (head.clone(), headers.clone())));
                return head_response(&head, &headers, &extra, body);
            }
            Next::Outcome(Outcome::Abort { fragments: 0, message }) if parts.pending.is_empty() && parts.terminal.is_none() => {
                guard.finish();
                return Err(failure(502, message));
            }
            Next::Outcome(Outcome::Abort { fragments, message }) => parts.set_terminal(fragments, Some(message), 1).map_err(|message| failure(502, message))?,
            Next::Outcome(outcome) if parts.pending.is_empty() && parts.terminal.is_none() => {
                guard.finish();
                return match outcome {
                    Outcome::Complete { head, headers, body } => head_response(&head, &headers, &extra, Body::from(body)),
                    Outcome::Fail { status, message } => Err(ApiError::new(status, message)),
                    Outcome::Status(json) => {
                        let mut response = Response::new(Body::from(json));
                        response.headers_mut().insert("content-type", HeaderValue::from_static("application/json"));
                        Ok(response)
                    }
                    _ => Err(failure(502, LOST)),
                };
            }
            _ => return Err(failure(502, LOST)),
        }
    }
}

fn body_stream(
    mut answer: Answer,
    mut guard: CancelGuard,
    permit: Option<OwnedSemaphorePermit>,
    limits: Limits,
    mut parts: Assembly,
    head: (ResponseHead, Headers),
) -> impl futures_util::Stream<Item = Result<Bytes, io::Error>> + Send + 'static {
    async_stream::stream! {
        let _permit = permit;
        let mut expected = 1u32;
        let mut gap_deadline: Option<Instant> = None;
        loop {
            if let Some(bytes) = parts.take(expected) {
                let Some(next) = expected.checked_add(1) else {
                    yield Err(io::Error::other(LOST));
                    break;
                };
                expected = next;
                gap_deadline = None;
                yield Ok(bytes);
                continue;
            }
            if parts.terminal.as_ref().is_some_and(|terminal| terminal.fragments == expected) {
                guard.finish();
                if let Some(message) = parts.terminal.take().and_then(|terminal| terminal.error) {
                    yield Err(io::Error::other(message));
                }
                break;
            }
            if parts.terminal.is_some() || !parts.pending.is_empty() {
                gap_deadline.get_or_insert_with(|| Instant::now() + limits.idle.unwrap_or(limits.start));
            }
            let timeout = gap_deadline.map(|t| t.saturating_duration_since(Instant::now())).or(limits.idle);
            if timeout.is_some_and(|time| time.is_zero()) {
                yield Err(io::Error::other(LOST));
                break;
            }
            let result = match answer.next(timeout).await {
                Next::Fragment(Fragment::Body { seq, bytes }) => parts.insert(seq, bytes, expected, limits),
                Next::Fragment(Fragment::Head { seq: 0, head: duplicate, headers }) if duplicate == head.0 && headers == head.1 => Ok(()),
                Next::Outcome(Outcome::End { fragments }) => parts.set_terminal(fragments, None, expected),
                Next::Outcome(Outcome::Abort { fragments, message }) => parts.set_terminal(fragments, Some(message), expected),
                Next::Quiet if gap_deadline.is_none() => Err("the answer was idle past events.answer_idle_ms"),
                _ => Err(LOST),
            };
            if let Err(message) = result {
                // A fast sender can fill a small member buffer before Hyper
                // polls the body. Let it flush the accepted response head
                // before signalling the broken stream to the HTTP client.
                tokio::task::yield_now().await;
                yield Err(io::Error::other(message));
                break;
            }
        }
    }
}
