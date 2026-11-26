//! Accepting request bodies.
//!
//! * **Inspected JSON** ([`collect_json`], the original): bounded by
//!   `max_json_bytes`, admitted against the buffered-JSON budget before a
//!   byte is read, with the JSON idle timeout between reads.
//! * **Everything else** ([`read_other`]): bounded by `max_upload_bytes`
//!   (uploads) or `max_json_bytes`.
//! * **Large bodies become a part series** ([`Parts`]): a body larger than
//!   `events.inline_body_bytes` is cut into `events.part_bytes` parts, each a
//!   claimable event, registered before the call. When the length is known
//!   up front (`Content-Length`) parts go out as they fill, so an upload is
//!   never held whole in the gateway.

use crate::errors::{ApiError, failure};
use apibond_wire::PartHead;
use apibond_wire::names::PART;
use axum::body::Body;
use bytes::{Bytes, BytesMut};
use futures_util::StreamExt;
use ruvent::Envelope;
use ruvent_client::producer::Producer;
use std::time::Duration;

/// The original's piece size for buffered JSON.
pub const QUANTUM: usize = 64 * 1024;

/// Where an accepted body went.
pub enum Accepted {
    Inline(Bytes),
    Series { id: String, count: u32, len: u64 },
}

pub async fn collect_json(body: Body, limit: usize, idle_ms: Option<u64>) -> Result<(Vec<Bytes>, usize), ApiError> {
    let mut input = body.into_data_stream();
    let mut pieces = Vec::new();
    let mut small = BytesMut::new();
    let mut total = 0usize;
    let mut reads = 0usize;
    loop {
        let next = if let Some(ms) = idle_ms {
            tokio::time::timeout(Duration::from_millis(ms), input.next()).await.map_err(|_| failure(408, "JSON request body idle timeout elapsed"))?
        } else {
            input.next().await
        };
        let Some(chunk) = next else { break };
        let mut chunk = chunk.map_err(|_| failure(400, "request body read failed"))?;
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
    pub inline_max: usize,
    pub part_bytes: usize,
    /// The parts' `expires`: the call's deadline.
    pub deadline: Duration,
}

impl Parts<'_> {
    /// A series is a stream of its own: its parts go on its channel, and its
    /// id (the part store's name for it) is that channel's text.
    fn new_series() -> String {
        ruvent::Channel::new().to_string()
    }

    async fn send(&self, head: &PartHead, bytes: &[u8]) -> Result<(), ApiError> {
        let channel = head.series.parse::<ruvent::Channel>().map_err(|_| failure(500, "a series id is its channel"))?;
        let event = Envelope::claimable(channel, PART, head.encode(bytes)).with_expires(self.deadline);
        self.producer.send(event).await.map(|_| ()).map_err(|e| failure(503, format!("event servers refused the request body: {e}")))
    }

    /// A body already in memory: inline, or cut into parts.
    pub async fn place(&self, data: Bytes) -> Result<Accepted, ApiError> {
        if data.len() <= self.inline_max {
            return Ok(Accepted::Inline(data));
        }
        let id = Self::new_series();
        let ranges = PartHead::cut(data.len(), self.part_bytes);
        let count = u32::try_from(ranges.len()).map_err(|_| failure(413, "too many parts"))?;
        for (index, range) in ranges.into_iter().enumerate() {
            let head = PartHead { series: id.clone(), index: index as u32, count, total: data.len() as u64 };
            self.send(&head, &data[range]).await?;
        }
        Ok(Accepted::Series { id, count, len: data.len() as u64 })
    }

    /// A body not inspected: read within `limit`; with a known length above
    /// the inline size, parts go out while reading.
    pub async fn read_other(&self, body: Body, limit: usize, content_length: Option<usize>) -> Result<Accepted, ApiError> {
        let mut input = body.into_data_stream();
        let streaming = content_length.filter(|n| *n > self.inline_max);
        let mut buffer = BytesMut::new();
        let mut seen = 0usize;
        let (id, count) = match streaming {
            Some(len) => (Self::new_series(), u32::try_from(len.div_ceil(self.part_bytes)).map_err(|_| failure(413, "too many parts"))?),
            None => (String::new(), 0),
        };
        let mut index = 0u32;
        while let Some(chunk) = input.next().await {
            let chunk = chunk.map_err(|_| failure(400, "request body read failed"))?;
            seen = seen.checked_add(chunk.len()).ok_or_else(|| failure(413, "upload size overflow"))?;
            if seen > limit {
                return Err(failure(413, "streaming request exceeds byte limit"));
            }
            buffer.extend_from_slice(&chunk);
            if let Some(len) = streaming {
                while buffer.len() >= self.part_bytes {
                    let part = buffer.split_to(self.part_bytes);
                    self.send(&PartHead { series: id.clone(), index, count, total: len as u64 }, &part).await?;
                    index += 1;
                }
            }
        }
        match streaming {
            Some(len) => {
                if seen != len {
                    return Err(failure(400, "request body length differs from Content-Length"));
                }
                if !buffer.is_empty() || index < count {
                    self.send(&PartHead { series: id.clone(), index, count, total: len as u64 }, &buffer).await?;
                }
                Ok(Accepted::Series { id, count, len: len as u64 })
            }
            None => self.place(buffer.freeze()).await,
        }
    }
}
