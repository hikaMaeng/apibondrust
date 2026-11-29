//! A request's channel to the HTTP response.
//!
//! Every request is a channel of its own, a UUIDv7 ([`open`]): the gateway
//! subscribes it as one fan-out member, then registers the request on it;
//! the worker answers on the same channel. Everything that arrives there is
//! this request's answer, in the order the worker sent it. There is nothing
//! to sort out; the gateway changes the protocol and writes.
//!
//! ```text
//! first event = outcome Complete       → whole response
//!             = outcome Fail           → apibond error envelope, its status
//!             = fragment Head (seq 0)  → status and headers now, then body fragments 1.. in order,
//!                                        ended by outcome End{n} (n checked) or Abort (connection cut)
//! ```
//!
//! A gap in the fragment numbers or a count that does not match ends the body
//! with an error: the client sees a cut response, never a silently shortened
//! one. The answer ends — and the member is dropped, which lets the
//! subscription go — when the outcome came, a limit passed, or the client
//! left; a client that left also gets its call cancelled.
//!
//! **The gateway measures** (the event side sets no deadline and never waits):
//!
//! | what | limit | past it |
//! | --- | --- | --- |
//! | until the answer starts (queue, capacity, body parts) | `events.call_deadline_ms` | 504, cancel |
//! | between two events once it started | `events.answer_idle_ms` | the body ends with an error, cancel |
//! | events the client has not taken yet | `events.fragment_backlog` (the member's buffer) | the fan-out detaches the member; the body ends with an error, cancel |

use crate::errors::{ApiError, failure};
use apibond_config::Events;
use apibond_wire::names::{CANCEL, FRAGMENT, OUTCOME};
use apibond_wire::{Fragment, Headers, Outcome, ResponseHead};
use axum::body::Body;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::Response;
use bytes::Bytes;
use ruvent::{Channel, Envelope};
use ruvent_client::producer::{Producer, Sent};
use ruvent_proxy::{Fanout, Member};
use std::io;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, mpsc};

/// How long the gateway waits for an answer.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub start: Duration,
    pub idle: Option<Duration>,
}

impl Limits {
    pub fn of(events: &Events) -> Limits {
        Limits { start: Duration::from_millis(events.call_deadline_ms), idle: events.answer_idle_ms.map(Duration::from_millis) }
    }
}

/// One request's channel, subscribed. Dropping it lets the subscription go.
pub struct Answer {
    pub channel: Channel,
    _member: Member,
    events: mpsc::Receiver<Arc<Envelope>>,
}

/// A fresh request channel, subscribed before the request is registered on it.
pub async fn open(fanout: &Fanout) -> Result<Answer, ApiError> {
    let channel = Channel::new();
    let unavailable = |e: ruvent_proxy::SubscribeError| failure(503, format!("event servers unavailable: {e}"));
    let (member, events) = fanout.attach().await.map_err(unavailable)?;
    member.subscribe(channel).await.map_err(unavailable)?;
    Ok(Answer { channel, _member: member, events })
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
        match event.event_type {
            FRAGMENT => Fragment::decode(&event.payload).map_or(Next::Garbled, Next::Fragment),
            OUTCOME => Outcome::decode(&event.payload).map_or(Next::Garbled, Next::Outcome),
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
    done: bool,
}

impl CancelGuard {
    pub fn new(producer: Producer, channel: Channel, request: Option<Sent>) -> Self {
        CancelGuard { producer, channel, request, done: false }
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

const LOST: &str = "the response head was lost in transit (request was not replayed)";

/// The answer as an HTTP response.
pub async fn answer(mut answer: Answer, mut guard: CancelGuard, permit: OwnedSemaphorePermit, extra: Extra, limits: Limits) -> Result<Response, ApiError> {
    // Past a limit, or with the stream gone, the guard's drop cancels the call.
    match answer.next(Some(limits.start)).await {
        Next::Quiet => Err(failure(504, "no answer within the call deadline")),
        Next::Ended => Err(failure(502, "the answer stream ended before the answer started")),
        Next::Garbled => Err(failure(502, LOST)),
        Next::Outcome(outcome) => {
            guard.finish();
            match outcome {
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
                Outcome::End { .. } => Err(failure(502, LOST)),
            }
        }
        Next::Fragment(Fragment::Head { seq: 0, head, headers }) => {
            let body = Body::from_stream(body_stream(answer, guard, permit, limits));
            head_response(&head, &headers, &extra, body)
        }
        Next::Fragment(_) => Err(failure(502, LOST)),
    }
}

/// The body: each body fragment is written as it arrives. The stream is
/// read only as fast as the client takes it, so a client that falls
/// `fragment_backlog` events behind is detached by the fan-out. A client
/// that leaves drops the stream, and with it the member and the guard.
fn body_stream(mut answer: Answer, mut guard: CancelGuard, permit: OwnedSemaphorePermit, limits: Limits) -> impl futures_util::Stream<Item = Result<Bytes, io::Error>> + Send + 'static {
    async_stream::stream! {
        let _permit = permit;
        let mut expected = 1u32;
        loop {
            match answer.next(limits.idle).await {
                Next::Fragment(Fragment::Body { seq, bytes }) if seq == expected => {
                    expected += 1;
                    yield Ok(bytes);
                }
                Next::Outcome(Outcome::End { fragments }) if fragments == expected => {
                    guard.finish();
                    break;
                }
                Next::Outcome(Outcome::Abort { message, .. }) => {
                    guard.finish();
                    yield Err(io::Error::other(message));
                    break;
                }
                Next::Outcome(_) => {
                    guard.finish();
                    yield Err(io::Error::other("response fragments were lost in transit"));
                    break;
                }
                Next::Quiet => {
                    yield Err(io::Error::other("the answer was idle past events.answer_idle_ms"));
                    break;
                }
                Next::Ended => {
                    yield Err(io::Error::other("the answer stream ended before its result (the client fell events.fragment_backlog events behind, or the event connection was lost)"));
                    break;
                }
                Next::Fragment(_) | Next::Garbled => {
                    yield Err(io::Error::other("response fragments were lost in transit"));
                    break;
                }
            }
        }
    }
}
