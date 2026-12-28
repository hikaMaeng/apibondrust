//! Accepting request bodies.
//!
//! * **Inspected JSON** ([`collect_json`] or [`collect_known`]): bounded by
//!   `max_json_bytes`, admitted against the buffered-JSON budget before a
//!   byte is read, with the JSON idle timeout between reads.
//! * **Everything else** ([`read_other`]): bounded by `max_upload_bytes`
//!   (uploads) or `max_json_bytes`.
//! * **Large bodies become a part series** ([`Parts`]): a body larger than
//!   `events.inline_body_bytes` is cut into `events.part_bytes` parts, each a
//!   claimable event, registered before the call. When the length is known
//!   up front (`Content-Length`), uploads need only a tail buffer. Inspected
//!   JSON retains the bytes for validation until the CALL can be registered.

mod inspected;
mod series;

use crate::errors::{ApiError, failure};
use apibond_wire::PartHead;
use apibond_wire::names::PART;
use axum::body::{Body, BodyDataStream};
use bytes::{Bytes, BytesMut};
use futures_util::StreamExt;
pub(crate) use inspected::collect_known;
use ruvent_client::producer::Producer;
use ruvent_contract::Envelope;
pub use series::Pending;
use std::time::Duration;

/// The original's piece size for buffered JSON.
pub const QUANTUM: usize = 64 * 1024;

/// Where an accepted body went.
pub enum Accepted {
    Inline(Bytes),
    Series(Pending),
}

async fn next_frame(input: &mut BodyDataStream, idle_ms: Option<u64>) -> Result<Option<Bytes>, ApiError> {
    let next = if let Some(ms) = idle_ms {
        tokio::time::timeout(Duration::from_millis(ms), input.next()).await.map_err(|_| failure(408, "JSON request body idle timeout elapsed"))?
    } else {
        input.next().await
    };
    next.transpose().map_err(|_| failure(400, "request body read failed"))
}

pub async fn collect_json(body: Body, limit: usize, idle_ms: Option<u64>) -> Result<(Vec<Bytes>, usize), ApiError> {
    let mut input = body.into_data_stream();
    let mut pieces = Vec::new();
    let mut small = BytesMut::new();
    let mut total = 0usize;
    let mut reads = 0usize;
    while let Some(mut chunk) = next_frame(&mut input, idle_ms).await? {
        total = total.checked_add(chunk.len()).ok_or_else(|| failure(413, "request body length overflow"))?;
        if total > limit {
            return Err(failure(413, "JSON request exceeds byte limit"));
        }
        while !chunk.is_empty() {
            if small.is_empty() && chunk.len() >= QUANTUM {
                pieces.push(chunk.split_to(QUANTUM));
            } else {
                let n = (QUANTUM - small.len()).min(chunk.len());
                small.extend_from_slice(&chunk.split_to(n));
                if small.len() == QUANTUM {
                    pieces.push(small.split().freeze());
                }
            }
        }
        reads += 1;
        if reads.is_multiple_of(4) {
            tokio::task::yield_now().await;
        }
    }
    if !small.is_empty() {
        pieces.push(small.freeze());
    }
    Ok((pieces, total))
}

pub fn assemble(mut pieces: Vec<Bytes>, total: usize) -> Bytes {
    if pieces.len() == 1 {
        return pieces.pop().unwrap_or_default();
    }
    let mut data = BytesMut::with_capacity(total);
    for piece in pieces {
        data.extend_from_slice(&piece);
    }
    data.freeze()
}

/// Registers the parts of one series.
pub struct Parts<'a> {
    pub producer: &'a Producer,
    pub events: &'a apibond_config::Events,
}

impl Parts<'_> {
    /// A series is a stream of its own: its parts go on its channel, and its
    /// id (the part store's name for it) is that channel's text.
    fn new_series() -> String {
        ruvent_contract::Channel::new().to_string()
    }

    async fn publish(producer: &Producer, head: &PartHead, bytes: &[u8]) -> Result<(), ApiError> {
        let channel = head.series.parse::<ruvent_contract::Channel>().map_err(|_| failure(500, "a series id is its channel"))?;
        let event = Envelope::claimable(channel, PART, head.encode(bytes));
        producer.send(event).await.map(|_| ()).map_err(|e| failure(503, format!("event servers refused the request body: {e}")))
    }

    /// A body already in memory: inline, or cut into parts.
    pub async fn place(&self, data: Bytes) -> Result<Accepted, ApiError> {
        if data.len() <= self.events.inline_body_bytes {
            return Ok(Accepted::Inline(data));
        }
        Pending::new(self, data.len())?.finish(&data).await
    }

    /// A body not inspected: with a known length above the inline size,
    /// publish full parts while reading and keep only an incomplete tail.
    pub async fn read_other(&self, body: Body, limit: usize, content_length: Option<usize>) -> Result<Accepted, ApiError> {
        let mut input = body.into_data_stream();
        let mut streaming = content_length.filter(|n| *n > self.events.inline_body_bytes).map(|len| Pending::new(self, len)).transpose()?;
        let part_bytes = self.events.part_bytes;
        let mut buffer = BytesMut::new();
        let mut seen = 0usize;
        loop {
            // Once a raw part leaves the gateway it cannot be replayed.
            // Do not register a CALL if its worker could have expired it.
            let next = match streaming.as_ref().and_then(Pending::remaining) {
                Some(left) if left.is_zero() => return Err(Pending::expired()),
                Some(left) => tokio::time::timeout(left, input.next()).await.map_err(|_| Pending::expired())?,
                None => input.next().await,
            };
            let Some(chunk) = next else { break };
            let mut chunk = chunk.map_err(|_| failure(400, "request body read failed"))?;
            seen = seen.checked_add(chunk.len()).ok_or_else(|| failure(413, "upload size overflow"))?;
            if seen > limit {
                return Err(failure(413, "streaming request exceeds byte limit"));
            }
            if content_length.is_some_and(|len| seen > len) {
                return Err(inspected::length_error());
            }
            if let Some(series) = streaming.as_mut() {
                while !chunk.is_empty() {
                    if buffer.is_empty() && chunk.len() >= part_bytes {
                        series.send(&chunk.split_to(part_bytes)).await?;
                    } else {
                        let n = (part_bytes - buffer.len()).min(chunk.len());
                        buffer.extend_from_slice(&chunk.split_to(n));
                        if buffer.len() == part_bytes {
                            series.send(&buffer).await?;
                            buffer.clear();
                        }
                    }
                }
            } else {
                buffer.extend_from_slice(&chunk);
            }
        }
        if content_length.is_some_and(|len| seen != len) {
            return Err(inspected::length_error());
        }
        match streaming {
            Some(mut series) => {
                if !buffer.is_empty() {
                    series.send(&buffer).await?;
                }
                Ok(Accepted::Series(series))
            }
            None => self.place(buffer.freeze()).await,
        }
    }
}
