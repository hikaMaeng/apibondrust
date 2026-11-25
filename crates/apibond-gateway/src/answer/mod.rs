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

use crate::errors::{ApiError, failure};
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
use tokio::sync::OwnedSemaphorePermit;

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
        RequestError::Timeout => failure(504, "no answer within the call deadline"),
        RequestError::Producer(e) => failure(503, format!("event servers unavailable: {e}")),
        RequestError::Closed => failure(503, "the gateway's event connection is closed"),
    }
}

/// The answer of `stream` as an HTTP response.
pub async fn answer(mut stream: Stream, mut guard: CancelGuard, permit: OwnedSemaphorePermit, extra: Extra) -> Result<Response, ApiError> {
    let first = stream.next().await.map_err(|e| {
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
                let body = Body::from_stream(body_stream(stream, guard, permit));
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

fn body_stream(mut stream: Stream, mut guard: CancelGuard, permit: OwnedSemaphorePermit) -> impl futures_util::Stream<Item = Result<Bytes, io::Error>> + Send + 'static {
    async_stream::try_stream! {
        let _permit = permit;
        let mut expected = 1u32;
        loop {
            let part = stream.next().await.map_err(|e| { guard.finish(); io::Error::other(e.to_string()) })?;
            match part {
                Some(Part::Fragment(fragment)) => match Fragment::decode(&fragment.payload) {
                    Ok(Fragment::Body { seq, bytes }) if seq == expected => {
                        expected += 1;
                        yield bytes;
                    }
                    _ => Err(io::Error::other("response fragments were lost in transit"))?,
                },
                Some(Part::Result(result)) => {
                    guard.finish();
                    match Outcome::decode(&result.payload) {
                        Ok(Outcome::End { fragments }) if fragments == expected && !stream.fragments_lost() => break,
                        Ok(Outcome::Abort { message, .. }) => Err(io::Error::other(message))?,
                        _ => Err(io::Error::other("response fragments were lost in transit"))?,
                    }
                }
                None => {
                    guard.finish();
                    break;
                }
            }
        }
    }
}
