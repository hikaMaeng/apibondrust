//! The part store: the pieces of a large request body (a chunk series) kept
//! on the local file system until the call that needs them consumes them.
//!
//! * **Storing a part** (any worker slot, any order, duplicates allowed):
//!   write `<index>.tmp-<n>`, rename to `<index>.part` (a re-stored part
//!   replaces itself with the same bytes). Then, if every part is there with
//!   the announced total length, create `complete` **exclusively**: exactly
//!   one storer wins and wakes the calls waiting for that series.
//! * **Waiting** ([`PartStore::wait`]): a call whose body is a series waits
//!   for `complete` — an in-process wake-up, not a poll — until its deadline.
//! * **Cleanup** (plan D4, no timer): a call removes its series once relayed;
//!   when a part opens a new series, series directories untouched for
//!   `series_keep_secs` are removed (calls that never came).
//!
//! The store is one directory on one machine: several worker processes may
//! share it only on a local disk (exclusive create is not atomic on every
//! network file system).
//!
//! | state | key | scope | lifetime | bound | cleared by |
//! | --- | --- | --- | --- | --- | --- |
//! | series directory | series id | `parts_dir` | first part ~ its call relayed, or `series_keep_secs` idle | series in flight | the call ([`PartStore::remove`]), the sweep at a new series |
//! | waiters | series id → wake-up | worker | a call waits ~ the series is removed | calls waiting (≤ call slots) | [`PartStore::remove`] |

use apibond_wire::PartHead;
use bytes::Bytes;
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
    waiters: Mutex<HashMap<String, Arc<Notify>>>,
    temp: AtomicU64,
}

/// A complete series: its part files in order and their lengths.
#[derive(Debug, Clone)]
pub struct Series {
    pub parts: Vec<(PathBuf, u64)>,
    pub len: u64,
}

impl PartStore {
    pub fn new(root: impl Into<PathBuf>, keep: Duration) -> Self {
        PartStore { root: root.into(), keep, waiters: Mutex::default(), temp: AtomicU64::new(0) }
    }

    fn dir(&self, series: &str) -> PathBuf {
        self.root.join(series)
    }

    /// Stores one part. Returns whether this store completed the series.
    pub async fn put(&self, head: &PartHead, bytes: &Bytes) -> io::Result<bool> {
        let dir = self.dir(&head.series);
        if !tokio::fs::try_exists(&dir).await? {
            tokio::fs::create_dir_all(&dir).await?;
            self.sweep(&head.series).await;
        }
        let n = self.temp.fetch_add(1, Ordering::Relaxed);
        let temp = dir.join(format!("{}.tmp-{n}", head.index));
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
            let waiter = self.waiters.lock().get(&head.series).cloned();
            if let Some(waiter) = waiter {
                waiter.notify_waiters();
            }
        }
        Ok(won)
    }

    /// Waits until series `id` of `count` parts and `len` bytes is complete, or `deadline`.
    pub async fn wait(&self, id: &str, count: u32, len: u64, deadline: Instant) -> Result<Series, String> {
        let dir = self.dir(id);
        let wake = self.waiters.lock().entry(id.to_owned()).or_insert_with(|| Arc::new(Notify::new())).clone();
        loop {
            let notified = wake.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if tokio::fs::try_exists(dir.join(COMPLETE)).await.unwrap_or(false) {
                let series = Self::scan(&dir, count).await.map_err(|e| format!("cannot read the body's parts: {e}"))?.ok_or("the body's parts are incomplete")?;
                if series.len != len {
                    return Err(format!("the body's parts hold {} bytes, the call announced {len}", series.len));
                }
                return Ok(series);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || tokio::time::timeout(left, notified).await.is_err() {
                return Err("the request body's parts did not all arrive before the call deadline".into());
            }
        }
    }

    /// Removes a consumed (or abandoned) series.
    pub async fn remove(&self, id: &str) {
        self.waiters.lock().remove(id);
        let _ = tokio::fs::remove_dir_all(self.dir(id)).await;
    }

    /// The part files of `dir` if all `count` are there.
    async fn scan(dir: &Path, count: u32) -> io::Result<Option<Series>> {
        let mut parts = Vec::with_capacity(count as usize);
        let mut len = 0u64;
        for index in 0..count {
            let path = dir.join(format!("{index}.part"));
            match tokio::fs::metadata(&path).await {
                Ok(meta) => {
                    len += meta.len();
                    parts.push((path, meta.len()));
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
            if entry.file_name().to_str() == Some(current) {
                continue;
            }
            let stale = entry.metadata().await.ok().and_then(|meta| meta.modified().ok()).and_then(|modified| now.duration_since(modified).ok()).is_some_and(|age| age > self.keep);
            if stale {
                let _ = tokio::fs::remove_dir_all(entry.path()).await;
            }
        }
    }
}

#[cfg(test)]
mod tests;
