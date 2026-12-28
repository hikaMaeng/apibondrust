use super::{Accepted, Parts};
use crate::errors::{ApiError, failure};
use apibond_pool::{Lease, Pool};
use apibond_wire::{BodyRef, PartHead};
use ruvent_client::producer::Producer;
use std::time::Duration;
use tokio::time::Instant;

/// The gateway can abandon a series until the CALL reaches a terminal result.
/// Cleanup also runs if the HTTP future is dropped at any await point.
pub struct Pending {
    producer: Producer,
    head: PartHead,
    part_bytes: usize,
    last_sent: Option<Instant>,
    keep: Duration,
    pending_pool: Option<Pool>,
    lease: Option<Lease>,
}

impl Pending {
    pub(super) fn new(sink: &Parts<'_>, len: usize) -> Result<Self, ApiError> {
        let part_bytes = sink.events.part_bytes;
        let count = u32::try_from(len.div_ceil(part_bytes)).map_err(|_| failure(413, "too many parts"))?;
        Ok(Self {
            producer: sink.producer.clone(),
            head: PartHead { series: Parts::new_series(), index: 0, count, total: len as u64 },
            part_bytes,
            last_sent: None,
            keep: Duration::from_secs(sink.events.series_keep_secs),
            pending_pool: None,
            lease: None,
        })
    }

    pub(crate) fn deferred(gw: &crate::Gateway, len: usize) -> Result<Self, ApiError> {
        let mut pending = Self::new(&Parts { producer: &gw.producer, events: &gw.config.events }, len)?;
        pending.pending_pool = Some(gw.pool.clone());
        Ok(pending)
    }

    pub(crate) fn take_lease(&mut self) -> Option<Lease> {
        self.lease.take()
    }

    pub(super) fn remaining(&self) -> Option<Duration> {
        self.last_sent.map(|last| self.keep.saturating_sub(last.elapsed()))
    }

    pub(super) fn expired() -> ApiError {
        failure(408, "the worker retention window elapsed between body parts")
    }

    fn stale(&self) -> bool {
        self.remaining().is_some_and(|left| left <= self.keep / 2)
    }

    pub(crate) async fn send(&mut self, bytes: &[u8]) -> Result<(), ApiError> {
        // A slow client sending just HTTP headers should not occupy a lane.
        if let Some(pool) = self.pending_pool.take() {
            self.lease = pool.acquire().await;
            if let Some(lease) = &self.lease {
                self.producer = lease.producer().clone();
            }
        }
        let remaining = self.remaining();
        self.last_sent.get_or_insert_with(Instant::now);
        let send = Parts::publish(&self.producer, &self.head, bytes);
        match remaining {
            Some(left) if left.is_zero() => return Err(Self::expired()),
            Some(left) => tokio::time::timeout(left, send).await.map_err(|_| Self::expired())??,
            None => send.await?,
        }
        self.last_sent = Some(Instant::now());
        self.head.index += 1;
        Ok(())
    }

    /// Only incomplete series can be staged ahead of authorization.
    pub(super) async fn stage(&mut self, data: &[u8]) -> Result<(), ApiError> {
        while self.head.index + 1 < self.head.count {
            let start = self.head.index as usize * self.part_bytes;
            let Some(part) = data.get(start..start + self.part_bytes) else { break };
            if self.stale() {
                break;
            }
            self.send(part).await?;
        }
        Ok(())
    }

    pub(crate) async fn finish(mut self, data: &[u8]) -> Result<Accepted, ApiError> {
        // A long upload or a slow classifier may outlive the worker's orphan
        // TTL. Retire that ID and replay the validated bytes exactly once.
        if self.stale() {
            self.abort();
            self.head.series = Parts::new_series();
            self.head.index = 0;
        }
        for bytes in data.chunks(self.part_bytes).skip(self.head.index as usize) {
            self.send(bytes).await?;
        }
        Ok(Accepted::Series(self))
    }

    pub(crate) fn body_ref(&self) -> BodyRef {
        BodyRef::Series { id: self.head.series.clone(), count: self.head.count, len: self.head.total }
    }

    pub(crate) fn streaming_ref(&self) -> BodyRef {
        BodyRef::Streaming { id: self.head.series.clone(), count: self.head.count, len: self.head.total }
    }

    pub(crate) fn commit(mut self) {
        self.last_sent = None;
    }

    fn abort(&mut self) {
        if self.last_sent.take().is_some()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let producer = self.producer.clone();
            let abort = PartHead::abort(self.head.series.clone());
            let keep = self.keep;
            handle.spawn(async move {
                // Orphan expiry is the fallback if the server is disconnected.
                let _ = tokio::time::timeout(keep, Parts::publish(&producer, &abort, &[])).await;
            });
        }
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.abort();
    }
}
