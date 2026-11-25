//! Turning a call's answer — fragments and a result from the event servers —
//! into the HTTP response.
//!
//! ```text
//! first part = result Complete       → whole response
//!            = result Fail           → apibond error envelope, its status
//!            = fragment Head (seq 0) → status and headers now, then body fragments 1.. in order,
//!                                      ended by result End{n} (n checked) or Abort (connection cut)
//! ```
//!
//! A gap in the fragment numbers, a lost-fragment mark, or a count that
//! does not match ends the body with an error: the client sees a cut
//! response, never a silently shortened one. Dropping the response before
//! its end (the client left) registers a cancel for the worker.
//!
//! **The gateway measures, not the SDK** (the requester sets no deadline and
//! drops nothing):
//!
//! | what | limit | past it |
//! | --- | --- | --- |
//! | until the answer starts (queue, capacity, body parts) | `events.call_deadline_ms` | 504 |
//! | between two parts once it started | `events.answer_idle_ms` | the body ends with an error, cancel |
//! | fragments the client has not taken yet | `events.fragment_backlog` | the body ends with an error, cancel |
//!
//! A relay task reads the answer as it arrives, so nothing piles up in the
//! SDK; what the client has not read waits in the relay's bounded queue.

use crate::errors::{ApiError, failure};
use apibond_config::Events;
use apibond_wire::names::{CANCEL, CANCEL_CHANNEL};
use apibond_wire::{Fragment, Headers, Outcome, ResponseHead};
use axum::body::Body;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::Response;
use bytes::Bytes;
use ruvent::{Envelope, EventId};
use ruvent_client::producer::Producer;
use ruvent_client::requester::{Part, RequestError, Stream};
use std::io;
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, mpsc, oneshot};

/// How long the gateway waits and how far a client may fall behind.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub start: Duration,
    pub idle: Option<Duration>,
    pub backlog: usize,
}

impl Limits {
    pub fn of(events: &Events) -> Limits {
        Limits { start: Duration::from_millis(events.call_deadline_ms), idle: events.answer_idle_ms.map(Duration::from_millis), backlog: events.fragment_backlog.max(1) }
    }
}

/// The next part, or `None` once `limit` passed.
async fn next_within(stream: &mut Stream, limit: Option<Duration>) -> Option<Result<Option<Part>, RequestError>> {
    match limit {
        Some(limit) => tokio::time::timeout(limit, stream.next()).await.ok(),
        None => Some(stream.next().await),
    }
}

/// Sends a cancel for its call if dropped before the answer ended.
pub struct CancelGuard {
    producer: Producer,
    correlation: EventId,
    done: bool,
}

impl CancelGuard {
    pub fn new(producer: Producer, correlation: EventId) -> Self {
        CancelGuard { producer, correlation, done: false }
    }

    pub fn finish(&mut self) {
        self.done = true;
    }
}

impl Drop for CancelGuard {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let producer = self.producer.clone();
        let cancel = Envelope::dispatch(CANCEL_CHANNEL, CANCEL, Bytes::new()).with_correlation(self.correlation);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = producer.send(cancel).await;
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

fn request_error(error: RequestError) -> ApiError {
    match error {
        RequestError::Producer(e) => failure(503, format!("event servers unavailable: {e}")),
        RequestError::Closed => failure(503, "the gateway's event connection is closed"),
    }
}

/// The answer of `stream` as an HTTP response.
pub async fn answer(mut stream: Stream, mut guard: CancelGuard, permit: OwnedSemaphorePermit, extra: Extra, limits: Limits) -> Result<Response, ApiError> {
    // Past the start limit the guard's drop cancels the call.
    let first = next_within(&mut stream, Some(limits.start)).await.ok_or_else(|| failure(504, "no answer within the call deadline"))?;
    let first = first.map_err(|e| {
        guard.finish();
        request_error(e)
    })?;
    match first {
        Some(Part::Result(result)) => {
            guard.finish();
            match Outcome::decode(&result.payload).map_err(|e| failure(502, e.to_string()))? {
                Outcome::Complete { head, headers, body } => {
                    drop(permit);
                    head_response(&head, &headers, &extra, Body::from(body))
                }
                Outcome::Fail { status, message } => Err(ApiError::new(status, message)),
                Outcome::Status(json) => {
                    let mut response = Response::new(Body::from(json));
                    response.headers_mut().insert("content-type", HeaderValue::from_static("application/json"));
                    Ok(response)
                }
                Outcome::Abort { message, .. } => Err(failure(502, message)),
                Outcome::End { .. } => Err(failure(502, "the response head was lost in transit (request was not replayed)")),
            }
        }
        Some(Part::Fragment(fragment)) => match Fragment::decode(&fragment.payload) {
            Ok(Fragment::Head { seq: 0, head, headers }) => {
                let body = Body::from_stream(body_stream(stream, guard, permit, limits));
                head_response(&head, &headers, &extra, body)
            }
            _ => Err(failure(502, "the response head was lost in transit (request was not replayed)")),
        },
        None => {
            guard.finish();
            Err(failure(502, "the answer ended without a result"))
        }
    }
}

/// The body: a relay task reads the answer as it arrives and hands the
/// bytes to the client through a queue of `limits.backlog`. A client that
/// falls that far behind, or an answer quiet for longer than `limits.idle`,
/// ends the body with an error and cancels the call.
fn body_stream(stream: Stream, guard: CancelGuard, permit: OwnedSemaphorePermit, limits: Limits) -> impl futures_util::Stream<Item = Result<Bytes, io::Error>> + Send + 'static {
    let (out, mut taken) = mpsc::channel(limits.backlog);
    let (verdict, ended) = oneshot::channel();
    tokio::spawn(async move {
        let _ = verdict.send(relay(stream, guard, permit, limits, out).await);
    });
    async_stream::stream! {
        while let Some(bytes) = taken.recv().await {
            yield Ok(bytes);
        }
        // Everything relayed is out; a body that did not end well ends with an error, never short.
        if let Ok(Err(error)) = ended.await {
            yield Err(error);
        }
    }
}

/// Relays one answer's body; its result is how the body ends.
async fn relay(mut stream: Stream, mut guard: CancelGuard, _permit: OwnedSemaphorePermit, limits: Limits, out: mpsc::Sender<Bytes>) -> Result<(), io::Error> {
    let mut expected = 1u32;
    loop {
        let part = tokio::select! {
            part = next_within(&mut stream, limits.idle) => part,
            // The client left while the answer was quiet: the guard's drop cancels the call.
            () = out.closed() => break Err(io::Error::other("the client left")),
        };
        let Some(part) = part else {
            break Err(io::Error::other("the answer was idle past events.answer_idle_ms"));
        };
        match part {
            Err(e) => {
                guard.finish();
                break Err(io::Error::other(e.to_string()));
            }
            Ok(Some(Part::Fragment(fragment))) => match Fragment::decode(&fragment.payload) {
                Ok(Fragment::Body { seq, bytes }) if seq == expected => {
                    expected += 1;
                    match out.try_send(bytes) {
                        Ok(()) => {}
                        // The client left: the guard's drop cancels the call.
                        Err(mpsc::error::TrySendError::Closed(_)) => break Err(io::Error::other("the client left")),
                        Err(mpsc::error::TrySendError::Full(_)) => break Err(io::Error::other("the client fell more than events.fragment_backlog fragments behind")),
                    }
                }
                _ => break Err(io::Error::other("response fragments were lost in transit")),
            },
            Ok(Some(Part::Result(result))) => {
                guard.finish();
                break match Outcome::decode(&result.payload) {
                    Ok(Outcome::End { fragments }) if fragments == expected && !stream.fragments_lost() => Ok(()),
                    Ok(Outcome::Abort { message, .. }) => Err(io::Error::other(message)),
                    _ => Err(io::Error::other("response fragments were lost in transit")),
                };
            }
            Ok(None) => {
                guard.finish();
                break Ok(());
            }
        }
    }
}
