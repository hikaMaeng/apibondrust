//! The upstream response back to the gateway.
//!
//! * A response that is not a stream and whose length is known and small
//!   (`events.inline_response_bytes`) comes back in the result event alone
//!   ([`Outcome::Complete`]): one event per call.
//! * Anything else is streamed: the head as fragment 0, the body as
//!   fragments 1.. (each at most `events.fragment_bytes`; chunks that have
//!   already arrived are merged, nothing waits to fill a fragment), then the
//!   result [`Outcome::End`] with the fragment count. A broken stream ends
//!   with [`Outcome::Abort`].
//! * The client going away (a cancel) stops reading upstream at once.

use crate::routing::{Routing, Scope, Selection};
use apibond_native::probe::{IdProbe, Observe};
use apibond_wire::{Fragment, Headers, Outcome, ResponseHead};
use bytes::{Bytes, BytesMut};
use futures_util::{FutureExt, StreamExt};
use ruvent_client::worker::Context;
use std::time::Duration;
use tokio::sync::Notify;

/// What the relay needs besides the response.
pub struct Relayed<'a> {
    pub cx: &'a Context,
    pub run: [u8; 16],
    pub replies: &'a crate::replies::Replies,
    pub routing: &'a Routing,
    pub selection: &'a Selection,
    pub scope: Scope,
    pub provider: &'static str,
    pub alias: &'a str,
    pub observe: Option<Observe>,
    pub cancel: &'a Notify,
    pub idle: Option<Duration>,
    pub inline_limit: usize,
    pub fragment_limit: usize,
}

enum Next {
    Chunk(Bytes),
    End,
    Failed(String),
    Cancelled,
}

impl Relayed<'_> {
    pub async fn relay(&self, upstream: reqwest::Response) -> Outcome {
        let status = upstream.status();
        let sse = upstream.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|s| s.starts_with("text/event-stream"));
        let mut cleaned = apibond_native::headers::clean_headers(upstream.headers(), false);
        if sse {
            cleaned.insert("x-accel-buffering", axum::http::HeaderValue::from_static("no"));
        }
        let headers: Headers = cleaned.iter().map(|(n, v)| (n.as_str().to_owned(), v.as_bytes().to_vec())).collect();
        let head = ResponseHead { status: status.as_u16(), backend: self.selection.backend.id.clone() };
        let inline = !sse && upstream.content_length().is_some_and(|n| n <= self.inline_limit as u64);
        let mut probe = self.observe.filter(|_| status.is_success() && upstream.headers().get("content-encoding").is_none_or(|v| v == "identity")).map(|observe| IdProbe::for_response(sse, observe));
        let mut input = upstream.bytes_stream();
        if inline {
            let mut body = BytesMut::new();
            loop {
                match self.next(&mut input).await {
                    Next::Chunk(chunk) => {
                        self.observe_chunk(&mut probe, &chunk);
                        body.extend_from_slice(&chunk);
                    }
                    Next::End => return Outcome::Complete { head, headers, body: body.freeze() },
                    Next::Failed(message) => {
                        self.selection.capacity.failed();
                        return Outcome::fail(502, message);
                    }
                    Next::Cancelled => return Outcome::Abort { fragments: 0, message: "cancelled by the client".into() },
                }
            }
        }
        let mut stream = self.replies.stream(self.cx).await;
        tokio::select! {
            biased;
            _ = self.cancel.notified() => Outcome::Abort { fragments: 0, message: "cancelled by the client".into() },
            outcome = async {
                let outcome = self.stream(&mut stream, head, headers, &mut input, &mut probe).await;
                if stream.committed().await { outcome } else { Outcome::Abort { fragments: 0, message:"event server did not confirm the response".into() } }
            } => outcome,
        }
    }

    async fn stream<S>(&self, stream: &mut crate::replies::Stream<'_>, head: ResponseHead, headers: Headers, mut input: S, probe: &mut Option<IdProbe>) -> Outcome
    where
        S: futures_util::Stream<Item = Result<Bytes, reqwest::Error>> + Unpin,
    {
        if stream.fragment(Fragment::head_for_run(self.run, 0, &head, &headers)).await.is_err() {
            return Outcome::Abort { fragments: 0, message: "the gateway's event connection changed during the response".into() };
        }
        let mut sent = 1u32;
        loop {
            let first = match self.next(&mut input).await {
                Next::Chunk(chunk) => chunk,
                Next::End => return Outcome::End { fragments: sent },
                Next::Failed(message) => {
                    self.selection.capacity.failed();
                    return Outcome::Abort { fragments: sent, message };
                }
                Next::Cancelled => return Outcome::Abort { fragments: sent, message: "cancelled by the client".into() },
            };
            // Merge what has already arrived; never wait to fill a fragment.
            let mut buffer = BytesMut::from(&first[..]);
            // Set when the end or an error was seen while merging.
            let mut ended: Option<Result<(), String>> = None;
            while buffer.len() < self.fragment_limit {
                match input.next().now_or_never() {
                    Some(Some(Ok(chunk))) => buffer.extend_from_slice(&chunk),
                    Some(Some(Err(error))) => {
                        ended = Some(Err(format!("upstream body failed: {error}")));
                        break;
                    }
                    Some(None) => {
                        ended = Some(Ok(()));
                        break;
                    }
                    None => break,
                }
            }
            let mut buffer = buffer.freeze();
            self.observe_chunk(probe, &buffer);
            while !buffer.is_empty() {
                let piece = buffer.split_to(self.fragment_limit.min(buffer.len()));
                if stream.fragment(Fragment::body_for_run(self.run, sent, &piece)).await.is_err() {
                    return Outcome::Abort { fragments: sent, message: "the gateway's event connection changed during the response".into() };
                }
                sent += 1;
            }
            match ended {
                Some(Ok(())) => return Outcome::End { fragments: sent },
                Some(Err(message)) => {
                    self.selection.capacity.failed();
                    return Outcome::Abort { fragments: sent, message };
                }
                None => {}
            }
        }
    }

    async fn next<S>(&self, input: &mut S) -> Next
    where
        S: futures_util::Stream<Item = reqwest::Result<Bytes>> + Unpin,
    {
        let read = async {
            match self.idle {
                Some(idle) => tokio::time::timeout(idle, input.next()).await.map_err(|_| "upstream body idle timeout".to_owned()),
                None => Ok(input.next().await),
            }
        };
        tokio::select! {
            biased;
            _ = self.cancel.notified() => Next::Cancelled,
            read = read => match read {
                Ok(Some(Ok(chunk))) => Next::Chunk(chunk),
                Ok(Some(Err(error))) => Next::Failed(format!("upstream body failed: {error}")),
                Ok(None) => Next::End,
                Err(message) => Next::Failed(message),
            },
        }
    }

    fn observe_chunk(&self, probe: &mut Option<IdProbe>, chunk: &[u8]) {
        if let Some(probe) = probe {
            probe.visit(chunk, |id| self.routing.remember(self.scope, self.provider, id, self.alias, self.selection.backend_index));
        }
    }
}
