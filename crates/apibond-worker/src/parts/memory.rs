//! Single-worker storage. Reserve once per series, including empty slots. A
//! yielded Bytes slice owns a reservation until the last HTTP write drops it.
use super::{Part, Series};
use apibond_wire::PartHead;
use bytes::Bytes;
use lru::LruCache;
use std::collections::HashMap;
use std::io;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

struct Reservation {
    remaining: Arc<AtomicUsize>,
    charge: usize,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.remaining.fetch_add(self.charge, Ordering::Relaxed);
    }
}

struct Buffer {
    _reservation: Arc<Reservation>,
    data: Bytes,
}

impl AsRef<[u8]> for Buffer {
    fn as_ref(&self) -> &[u8] {
        &self.data
    }
}

struct Pending {
    slots: Vec<Option<Bytes>>,
    received: usize,
    bytes: u64,
    total: u64,
    reservation: Arc<Reservation>,
}

impl Pending {
    fn reserve(head: &PartHead, remaining: &Arc<AtomicUsize>) -> Option<Self> {
        let count = head.count as usize;
        let overhead = count.checked_mul(size_of::<Buffer>() + size_of::<Option<Bytes>>())?;
        let charge = usize::try_from(head.total).ok()?.checked_add(overhead)?.checked_add(size_of::<Self>())?;
        remaining.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(charge)).ok()?;
        let reservation = Arc::new(Reservation { remaining: remaining.clone(), charge });
        Some(Self { slots: vec![None; count], received: 0, bytes: 0, total: head.total, reservation })
    }

    fn insert(&mut self, head: &PartHead, bytes: &Bytes) -> io::Result<bool> {
        if head.total != self.total || head.count as usize != self.slots.len() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "inconsistent part metadata"));
        }
        let slot = &mut self.slots[head.index as usize];
        if let Some(existing) = slot {
            if existing != bytes {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "conflicting duplicate part"));
            }
            return Ok(false);
        }
        let n = self.bytes + bytes.len() as u64;
        let complete = self.received + 1 == head.count as usize;
        // A prefix must leave room for every outstanding, non-empty part.
        let missing = head.count as u64 - self.received as u64 - 1;
        if n > self.total - missing || (complete && n != self.total) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid total part length"));
        }
        *slot = Some(Bytes::from_owner(Buffer { _reservation: self.reservation.clone(), data: bytes.clone() }));
        self.received += 1;
        self.bytes = n;
        Ok(complete)
    }

    fn into_series(self) -> Series {
        let parts = self
            .slots
            .into_iter()
            .flatten()
            .map(|b| {
                let len = b.len() as u64;
                (Part::Memory(b), len)
            })
            .collect();
        Series { parts, len: self.total }
    }
}

// A disk decision must remain stable even if a different stream frees budget.
struct Entry {
    updated: Instant,
    memory: Option<Pending>,
}

pub(super) struct Cache {
    remaining: Arc<AtomicUsize>,
    single: bool,
    active: HashMap<String, Entry>,
    retired: LruCache<String, Instant>,
    cancelled: LruCache<String, Instant>,
    marker_epoch: u64,
    keep: Duration,
}

pub(super) enum Lookup {
    Disk,
    Pending,
    Complete(Series),
}

pub(super) enum Chunk {
    Probe,
    Disk,
    Pending,
    Ready(Bytes),
}

impl Cache {
    pub(super) fn new(budget: usize, keep: Duration) -> Self {
        let limit = NonZeroUsize::new(8192).unwrap();
        Self { remaining: Arc::new(AtomicUsize::new(budget)), single: budget > 0, active: HashMap::new(), retired: LruCache::new(limit), cancelled: LruCache::new(limit), marker_epoch: 0, keep }
    }

    pub(super) fn retired(&self, id: &str) -> bool {
        self.cancelled.peek(id).or_else(|| self.retired.peek(id)).is_some_and(|at| at.elapsed() < self.keep)
    }

    pub(super) fn needs_probe(&self, id: &str) -> Option<u64> {
        (self.single && !self.retired(id) && !self.active.contains_key(id)).then_some(self.marker_epoch)
    }

    pub(super) fn marker_published(&mut self) {
        self.marker_epoch = self.marker_epoch.wrapping_add(1);
    }

    // Independently bound successful and cancelled IDs. Neither traffic burst
    // can evict the other. Overflow cancellations use shared-store markers.
    pub(super) fn remember_abort(&mut self, id: &str) -> bool {
        if !self.single || (self.cancelled.len() == self.cancelled.cap().get() && !self.cancelled.contains(id) && self.cancelled.peek_lru().is_some_and(|(_, t)| t.elapsed() < self.keep)) {
            return false;
        }
        self.retired.pop(id);
        self.cancelled.put(id.to_owned(), Instant::now());
        true
    }

    fn consumed(&mut self, id: &str) {
        if self.cancelled.peek(id).is_none_or(|at| at.elapsed() >= self.keep) {
            self.cancelled.pop(id);
            self.retired.put(id.to_owned(), Instant::now());
        }
    }

    pub(super) fn put(&mut self, head: &PartHead, bytes: &Bytes, resume_spill: bool) -> io::Result<Option<bool>> {
        if self.retired(&head.series) {
            return Ok(Some(false));
        }
        if !self.single {
            return Ok(None);
        }
        let entry = self.active.entry(head.series.clone()).or_insert_with(|| Entry { updated: Instant::now(), memory: if resume_spill { None } else { Pending::reserve(head, &self.remaining) } });
        entry.updated = Instant::now();
        entry.memory.as_mut().map(|memory| memory.insert(head, bytes)).transpose()
    }

    // Retain original slots to check duplicates even after yielding a prefix.
    pub(super) fn chunk(&mut self, id: &str, count: u32, len: u64, index: u32) -> Result<Chunk, String> {
        if self.retired(id) {
            return Err("the request body's series has been retired".into());
        }
        let Some(entry) = self.active.get(id) else {
            return if index == 0 { Ok(Chunk::Probe) } else { Err("body series disappeared".into()) };
        };
        let Some(pending) = &entry.memory else { return Ok(Chunk::Disk) };
        if pending.total != len || pending.slots.len() != count as usize {
            return Err("body series does not match the call".into());
        }
        let Some(bytes) = pending.slots[index as usize].clone() else { return Ok(Chunk::Pending) };
        if index + 1 == count {
            if pending.received != pending.slots.len() {
                return Ok(Chunk::Pending);
            }
            self.active.remove(id);
            self.consumed(id);
        }
        Ok(Chunk::Ready(bytes))
    }

    pub(super) fn lookup(&mut self, id: &str, count: u32, len: u64) -> Result<Lookup, String> {
        if self.retired(id) {
            return Err("the request body's series has been retired".into());
        }
        let Some(pending) = self.active.get(id).and_then(|e| e.memory.as_ref()) else { return Ok(Lookup::Disk) };
        if pending.total != len || pending.slots.len() != count as usize {
            return Err("body series does not match the call".into());
        }
        if pending.received != pending.slots.len() {
            return Ok(Lookup::Pending);
        }
        let complete = self.active.remove(id).unwrap().memory.unwrap();
        self.consumed(id);
        Ok(Lookup::Complete(complete.into_series()))
    }

    /// Returns true when files may need removing.
    pub(super) fn retire(&mut self, id: &str, aborted: bool) -> bool {
        let disk = self.active.remove(id).map_or_else(|| !self.retired(id) || self.cancelled.contains(id), |entry| entry.memory.is_none());
        if !aborted {
            self.consumed(id);
        }
        disk
    }

    pub(super) fn expire(&mut self, pinned: impl Fn(&str) -> bool) {
        self.active.retain(|id, e| e.updated.elapsed() < self.keep || pinned(id));
        for ids in [&mut self.retired, &mut self.cancelled] {
            while ids.peek_lru().is_some_and(|(_, at)| at.elapsed() >= self.keep) {
                ids.pop_lru();
            }
        }
    }

    pub(super) fn available(&self) -> usize {
        self.remaining.load(Ordering::Relaxed)
    }
}
