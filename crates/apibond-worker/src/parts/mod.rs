//! A single worker can keep a bounded set of series in memory. If it cannot
//! reserve a whole series, all its parts go to disk. With no memory budget
//! workers sharing a local directory can claim different parts of a series.
//!
//! * **Spilling a part** (any worker slot, any order, duplicates allowed):
//!   write `<index>.tmp-<n>`, rename to `<index>.part` (a re-stored part
//!   replaces itself with the same bytes). Then, if every part is there with
//!   the announced total length, create `complete` **exclusively**: exactly
//!   one storer wins and wakes the calls waiting for that series.
//! * **Waiting** ([`PartStore::wait`]): local completion wakes the call. A
//!   file waiter also checks for completion by another worker.
//! * **Cleanup**: cancellation and consumption retire a series. The worker
//!   sweeps abandoned bodies even when another request never arrives.
//!
//! The store is one directory on one machine: several worker processes may
//! share it only on a local disk (exclusive create is not atomic on every
//! network file system).
//!
//! | state | key | scope | lifetime | bound | cleared by |
//! | --- | --- | --- | --- | --- | --- |
//! | series directory | series id | `parts_dir` | first part ~ its call relayed, or `series_keep_secs` idle | series in flight | the call ([`PartStore::remove`]), the sweep at a new series |
//! | waiters | series id → wake-up | worker | a call waits ~ the series is removed | calls waiting (≤ call slots) | [`PartStore::remove`] |

mod memory;

use apibond_wire::{PartHead, part::valid_series};
use bytes::Bytes;
use memory::{Cache, Chunk, Lookup};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::Notify;

const COMPLETE: &str = "complete";

pub struct PartStore {
    root: PathBuf,
    keep: Duration,
    waiters: Mutex<HashMap<String, Arc<Reader>>>,
    temp: AtomicU64,
    cache: Mutex<Cache>,
    budget: usize,
    memory_series: AtomicU64,
    streaming_series: AtomicU64,
    file_series: AtomicU64,
}

#[derive(serde::Serialize)]
pub struct Stats {
    pub budget_bytes: usize,
    pub reserved_bytes: usize,
    pub memory_series: u64,
    pub streaming_series: u64,
    pub file_series: u64,
}

#[derive(Default)]
struct Reader {
    wake: Notify,
    abort: Notify,
    file: Mutex<Option<std::fs::File>>,
}

pub(crate) struct Pin<'a> {
    store: &'a PartStore,
    id: &'a str,
    wake: Arc<Reader>,
}

impl Pin<'_> {
    // The upstream may stop polling its request body while the TCP buffer
    // is full. Watch cancellation independently, including before selection.
    pub(crate) async fn aborted(&self) {
        let aborted = self.wake.abort.notified();
        tokio::pin!(aborted);
        aborted.as_mut().enable();
        if valid_series(self.id).is_err() {
            return;
        }
        let probe = {
            let cache = self.store.cache.lock();
            if cache.retired(self.id) {
                return;
            }
            cache.needs_probe(self.id).is_some()
        };
        if self.store.budget != 0 {
            if !probe || !tokio::fs::try_exists(self.store.abort_marker(self.id)).await.unwrap_or(false) {
                aborted.await;
            }
            return;
        }
        // A shared store can receive the marker in another process.
        while !tokio::fs::try_exists(self.store.abort_marker(self.id)).await.unwrap_or(false) {
            if tokio::time::timeout(Duration::from_millis(50), &mut aborted).await.is_ok() {
                break;
            }
        }
    }
}

impl Drop for Pin<'_> {
    fn drop(&mut self) {
        let mut waiters = self.store.waiters.lock();
        if Arc::strong_count(&self.wake) == 2 && waiters.get(self.id).is_some_and(|w| Arc::ptr_eq(&self.wake, w)) {
            waiters.remove(self.id);
        }
    }
}

#[derive(Debug, Clone)]
pub enum Part {
    File(PathBuf),
    Memory(Bytes),
}

/// A complete series in index order.
#[derive(Debug, Clone)]
pub struct Series {
    pub parts: Vec<(Part, u64)>,
    pub len: u64,
}

impl PartStore {
    pub fn new(root: impl Into<PathBuf>, keep: Duration) -> Self {
        Self::with_budget(root, keep, 0)
    }

    pub fn with_budget(root: impl Into<PathBuf>, keep: Duration, bytes: usize) -> Self {
        PartStore {
            root: root.into(),
            keep,
            waiters: Mutex::default(),
            temp: AtomicU64::new(0),
            cache: Mutex::new(Cache::new(bytes, keep)),
            budget: bytes,
            memory_series: AtomicU64::new(0),
            streaming_series: AtomicU64::new(0),
            file_series: AtomicU64::new(0),
        }
    }

    pub fn reserved_bytes(&self) -> usize {
        self.budget - self.cache.lock().available()
    }

    /// Series counters include only fully checked bodies handed to a relay.
    pub fn stats(&self) -> Stats {
        Stats {
            budget_bytes: self.budget,
            reserved_bytes: self.reserved_bytes(),
            memory_series: self.memory_series.load(Ordering::Relaxed),
            streaming_series: self.streaming_series.load(Ordering::Relaxed),
            file_series: self.file_series.load(Ordering::Relaxed),
        }
    }

    pub(crate) fn pin<'a>(&'a self, id: &'a str) -> Pin<'a> {
        let wake = self.waiters.lock().entry(id.to_owned()).or_default().clone();
        Pin { store: self, id, wake }
    }

    pub(crate) fn start_sweeper(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let interval = self.keep.min(Duration::from_secs(30));
        tokio::spawn(async move {
            loop {
                let Some(store) = weak.upgrade() else { break };
                store.cache.lock().expire(|id| store.waiters.lock().contains_key(id));
                store.sweep("").await;
                drop(store);
                tokio::time::sleep(interval).await;
            }
        });
    }

    fn dir(&self, series: &str) -> PathBuf {
        self.root.join(series)
    }

    /// Stores one part. Returns whether this store completed the series.
    pub async fn put(&self, head: &PartHead, bytes: &Bytes) -> io::Result<bool> {
        valid_series(&head.series).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        if head.is_abort(bytes) {
            let local = self.cache.lock().remember_abort(&head.series);
            if !local {
                tokio::fs::create_dir_all(&self.root).await?;
                tokio::fs::write(self.abort_marker(&head.series), []).await?;
                self.cache.lock().marker_published();
            }
            let disk = self.cache.lock().retire(&head.series, true);
            if let Some(reader) = self.waiters.lock().get(&head.series) {
                reader.abort.notify_waiters();
            }
            self.wake(&head.series);
            if disk {
                self.discard_files(&head.series).await;
            }
            return Ok(false);
        }
        if head.index >= head.count || head.count as u64 > head.total || bytes.is_empty() || bytes.len() as u64 > head.total {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid part dimensions"));
        }
        // A restarted single worker may still own a partially spilled series.
        let memory = loop {
            let probe = self.cache.lock().needs_probe(&head.series);
            if probe.is_some() && tokio::fs::try_exists(self.abort_marker(&head.series)).await? {
                return Ok(false);
            }
            let resume_spill = probe.is_some() && tokio::fs::try_exists(self.dir(&head.series)).await?;
            let mut cache = self.cache.lock();
            // A marker can be published or a live series can be retired while
            // filesystem metadata is in flight. Recheck before admission.
            if cache.needs_probe(&head.series) != probe {
                continue;
            }
            break cache.put(head, bytes, resume_spill)?;
        };
        if let Some(won) = memory {
            self.wake(&head.series);
            return Ok(won);
        }
        let result = self.put_file(head, bytes).await;
        if self.aborted(&head.series).await? {
            self.discard_files(&head.series).await;
            return Ok(false);
        }
        result
    }

    fn abort_marker(&self, id: &str) -> PathBuf {
        self.root.join(format!("{id}.aborted"))
    }

    async fn aborted(&self, id: &str) -> io::Result<bool> {
        if self.cache.lock().retired(id) {
            return Ok(true);
        }
        tokio::fs::try_exists(self.abort_marker(id)).await
    }

    fn wake(&self, id: &str) {
        if let Some(wake) = self.waiters.lock().get(id) {
            wake.wake.notify_waiters();
        }
    }

    // CLAIM and ABORT can land in different processes. A relay keeps the
    // completion file locked across lazy opens of subsequent body parts.
    async fn discard_files(&self, id: &str) {
        let dir = self.dir(id);
        let _guard = match tokio::fs::File::open(dir.join(COMPLETE)).await {
            Ok(file) => {
                let file = file.into_std().await;
                if file.try_lock().is_err() {
                    return;
                }
                Some(file)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(_) => return,
        };
        let _ = tokio::fs::remove_dir_all(dir).await;
    }

    async fn put_file(&self, head: &PartHead, bytes: &Bytes) -> io::Result<bool> {
        if self.aborted(&head.series).await? {
            return Ok(false);
        }
        let dir = self.dir(&head.series);
        if !tokio::fs::try_exists(&dir).await? {
            tokio::fs::create_dir_all(&dir).await?;
            self.sweep(&head.series).await;
        }
        let n = self.temp.fetch_add(1, Ordering::Relaxed);
        let temp = dir.join(format!("{}.tmp-{}-{n}", head.index, std::process::id()));
        tokio::fs::write(&temp, bytes).await?;
        tokio::fs::rename(&temp, dir.join(format!("{}.part", head.index))).await?;
        let Some(series) = Self::scan(&dir, head.count).await? else { return Ok(false) };
        if series.len != head.total {
            return Ok(false);
        }
        let won = match tokio::fs::OpenOptions::new().write(true).create_new(true).open(dir.join(COMPLETE)).await {
            Ok(_) => true,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => false,
            Err(error) => return Err(error),
        };
        if won {
            self.wake(&head.series);
        }
        Ok(won)
    }

    /// None on the first read selects the existing, fully checked disk path.
    pub(crate) async fn chunk(&self, id: &str, count: u32, len: u64, index: u32, deadline: Instant) -> Result<Option<Bytes>, String> {
        valid_series(id).map_err(|e| e.to_string())?;
        if count < 2 || index >= count || len < u64::from(count) {
            return Err("invalid streaming body dimensions".into());
        }
        if self.budget == 0 {
            return Ok(None);
        }
        let pin = self.pin(id);
        loop {
            let notified = pin.wake.wake.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let state = self.cache.lock().chunk(id, count, len, index)?;
            match state {
                Chunk::Ready(bytes) => {
                    if index + 1 == count {
                        self.memory_series.fetch_add(1, Ordering::Relaxed);
                        self.streaming_series.fetch_add(1, Ordering::Relaxed);
                    }
                    return Ok(Some(bytes));
                }
                Chunk::Disk => return Ok(None),
                Chunk::Pending => {}
                Chunk::Probe => {
                    if self.aborted(id).await.map_err(|e| e.to_string())? {
                        return Err("body series aborted".into());
                    }
                    if tokio::fs::try_exists(self.dir(id)).await.map_err(|e| e.to_string())? {
                        return Ok(None);
                    }
                }
            }
            tokio::time::timeout_at(deadline.into(), notified).await.map_err(|_| "request body part did not arrive before the call deadline")?;
        }
    }

    /// Waits until series `id` of `count` parts and `len` bytes is complete, or `deadline`.
    pub async fn wait(&self, id: &str, count: u32, len: u64, deadline: Instant) -> Result<Series, String> {
        valid_series(id).map_err(|e| e.to_string())?;
        if count == 0 {
            return Err("empty body series".into());
        }
        let dir = self.dir(id);
        let pin = self.pin(id);
        loop {
            let notified = pin.wake.wake.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let disk = match self.cache.lock().lookup(id, count, len)? {
                Lookup::Complete(series) => {
                    self.memory_series.fetch_add(1, Ordering::Relaxed);
                    return Ok(series);
                }
                Lookup::Pending => false,
                Lookup::Disk => true,
            };
            if disk && self.aborted(id).await.map_err(|e| e.to_string())? {
                return Err("body series aborted".into());
            }
            if disk && tokio::fs::try_exists(dir.join(COMPLETE)).await.unwrap_or(false) {
                let file = tokio::fs::File::open(dir.join(COMPLETE)).await.map_err(|e| e.to_string())?.into_std().await;
                file.try_lock_shared().map_err(|e| e.to_string())?;
                if self.aborted(id).await.map_err(|e| e.to_string())? {
                    return Err("body series aborted".into());
                }
                let series = Self::scan(&dir, count).await.map_err(|e| format!("cannot read the body's parts: {e}"))?.ok_or("the body's parts are incomplete")?;
                if series.len != len {
                    return Err(format!("the body's parts hold {} bytes, the call announced {len}", series.len));
                }
                *pin.wake.file.lock() = Some(file);
                self.file_series.fetch_add(1, Ordering::Relaxed);
                return Ok(series);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("the request body's parts did not all arrive before the call deadline".into());
            }
            let interval = if self.budget == 0 { left.min(Duration::from_millis(50)) } else { left };
            let _ = tokio::time::timeout(interval, notified).await;
        }
    }

    /// Removes a consumed (or abandoned) series.
    pub async fn remove(&self, id: &str) {
        if valid_series(id).is_err() {
            return;
        }
        let aborted = self.aborted(id).await.unwrap_or(false);
        let disk = self.cache.lock().retire(id, aborted);
        if let Some(wake) = self.waiters.lock().remove(id) {
            wake.file.lock().take();
            wake.wake.notify_waiters();
        }
        if disk {
            self.discard_files(id).await;
        }
    }

    /// The part files of `dir` if all `count` are there.
    async fn scan(dir: &Path, count: u32) -> io::Result<Option<Series>> {
        let mut parts = Vec::new();
        let mut len = 0u64;
        for index in 0..count {
            let path = dir.join(format!("{index}.part"));
            match tokio::fs::metadata(&path).await {
                Ok(meta) => {
                    len += meta.len();
                    parts.push((Part::File(path), meta.len()));
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error),
            }
        }
        Ok(Some(Series { parts, len }))
    }

    /// Removes series directories (other than `current`) idle past the keep time.
    async fn sweep(&self, current: &str) {
        let Ok(mut entries) = tokio::fs::read_dir(&self.root).await else { return };
        let now = SystemTime::now();
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name();
            let Some(id) = name.to_str() else { continue };
            if id == current || self.waiters.lock().contains_key(id) {
                continue;
            }
            let stale = entry.metadata().await.ok().and_then(|meta| meta.modified().ok()).and_then(|modified| now.duration_since(modified).ok()).is_some_and(|age| age > self.keep);
            if stale && id.strip_suffix(".aborted").is_some_and(|s| valid_series(s).is_ok()) {
                let _ = tokio::fs::remove_file(entry.path()).await;
            } else if stale && valid_series(id).is_ok() {
                self.discard_files(id).await;
            }
        }
    }
}

#[cfg(test)]
mod tests;
