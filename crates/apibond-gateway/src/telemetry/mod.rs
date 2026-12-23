use crate::errors::ApiError;
use axum::body::Body;
use axum::response::Response;
use bytes::Bytes;
use http_body::{Body as HttpBody, Frame, SizeHint};
use parking_lot::Mutex;
use serde::Serialize;
use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

mod usage;
use usage::{Format, Tail};

const CAPACITY: usize = 4096;

// The dashboard drains this buffer through the existing loopback admin API.
#[derive(Default)]
pub(crate) struct Buffer {
    enabled: AtomicBool,
    pending: Mutex<VecDeque<Pending>>,
}

impl Buffer {
    pub(crate) fn enable(&self) {
        let mut pending = self.pending.lock();
        if pending.capacity() < CAPACITY {
            pending.reserve_exact(CAPACITY);
        }
        self.enabled.store(true, Ordering::Relaxed);
    }

    pub(crate) fn observe(self: &Arc<Self>, token_id: Option<[u8; 8]>) -> Option<Observation> {
        self.enabled.load(Ordering::Relaxed).then(|| Observation { token_id, buffer: self.clone(), started: Instant::now(), model: None, format: None })
    }

    fn push(&self, record: Pending) {
        let Some(mut pending) = self.pending.try_lock() else { return };
        let evicted = if pending.len() == CAPACITY { pending.pop_front() } else { None };
        pending.push_back(record);
        drop(pending);
        drop(evicted);
    }

    pub(crate) fn drain(&self) -> Vec<Record> {
        if self.pending.lock().is_empty() {
            return Vec::new();
        }
        let spare = VecDeque::with_capacity(CAPACITY);
        let drained = std::mem::replace(&mut *self.pending.lock(), spare);
        drained.into_iter().map(Pending::into_record).collect()
    }
}

pub(crate) struct Observation {
    token_id: Option<[u8; 8]>,
    buffer: Arc<Buffer>,
    started: Instant,
    model: Option<String>,
    format: Option<Format>,
}

impl Observation {
    pub(crate) fn model(&mut self, model: &str, path: &str, single_completion: bool) {
        self.model = Some(model.to_owned());
        self.format = Format::for_path(path, single_completion);
    }

    pub(crate) fn hosted_tools(&mut self) {
        // The final round can report its own usage, omitting earlier rounds.
        self.format = None;
    }

    pub(crate) fn relay(mut self, result: Result<Response, ApiError>) -> Result<Response, ApiError> {
        let Some(model) = self.model.take().or_else(|| self.token_id.map(|_| String::new())) else { return result };
        let mut record = Pending::new(model, self.token_id.take());
        let mut response = match result {
            Ok(response) => response,
            Err(error) => {
                record.status = error.status;
                record.finish(self.started, Outcome::Complete);
                self.buffer.push(record);
                return Err(error);
            }
        };
        record.status = response.status().as_u16();
        let headers = response.headers();
        record.backend = headers.get("x-apibond-backend").and_then(|value| value.to_str().ok()).map(str::to_owned);
        if response.status().is_success() && headers.get("content-encoding").is_none_or(|value| value == "identity") {
            let content_type = headers.get("content-type").and_then(|value| value.to_str().ok()).unwrap_or("");
            record.tail = self.format.and_then(|format| Tail::new(format, content_type));
        }
        if response.body().is_end_stream() {
            record.finish(self.started, Outcome::Complete);
            self.buffer.push(record);
        } else {
            let inner = std::mem::take(response.body_mut());
            *response.body_mut() = Body::new(ObservedBody { inner, buffer: self.buffer.clone(), started: self.started, record: Some(record) });
        }
        Ok(response)
    }
}

impl Drop for Observation {
    fn drop(&mut self) {
        if let Some(model) = self.model.take().or_else(|| self.token_id.map(|_| String::new())) {
            let mut record = Pending::new(model, self.token_id.take());
            record.finish(self.started, Outcome::Cancelled);
            self.buffer.push(record);
        }
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Complete,
    Failed,
    Cancelled,
}

#[derive(Serialize)]
pub(crate) struct Record {
    token_id: Option<String>,
    input_tokens: Option<u64>,
    model: String,
    backend: Option<String>,
    status: u16,
    outcome: Outcome,
    completed_at_ms: u64,
    duration_ms: u64,
    first_byte_ms: Option<u64>,
    output_tokens: Option<u64>,
}

struct Pending {
    token_id: Option<[u8; 8]>,
    model: String,
    backend: Option<String>,
    status: u16,
    outcome: Outcome,
    completed_at_ms: u64,
    duration_ms: u64,
    first_byte_ms: Option<u64>,
    tail: Option<Tail>,
}

impl Pending {
    fn new(model: String, token_id: Option<[u8; 8]>) -> Self {
        Self { token_id, model, backend: None, status: 0, outcome: Outcome::Cancelled, completed_at_ms: 0, duration_ms: 0, first_byte_ms: None, tail: None }
    }

    fn finish(&mut self, started: Instant, outcome: Outcome) {
        self.completed_at_ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
        self.duration_ms = started.elapsed().as_millis() as u64;
        self.outcome = outcome;
        if matches!(outcome, Outcome::Failed) {
            self.tail = None;
        }
    }

    fn into_record(self) -> Record {
        let usage = self.tail.map(Tail::read).unwrap_or_default();
        let outcome = if usage.failed {
            Outcome::Failed
        } else if usage.ended && matches!(self.outcome, Outcome::Cancelled) {
            Outcome::Complete
        } else {
            self.outcome
        };
        Record {
            token_id: self.token_id.map(|id| format!("{:016x}", u64::from_be_bytes(id))),
            input_tokens: if matches!(outcome, Outcome::Complete) { usage.input } else { None },
            model: self.model,
            backend: self.backend,
            status: self.status,
            outcome,
            completed_at_ms: self.completed_at_ms,
            duration_ms: self.duration_ms,
            first_byte_ms: self.first_byte_ms,
            output_tokens: if matches!(outcome, Outcome::Complete) { usage.tokens } else { None },
        }
    }
}

struct ObservedBody {
    inner: Body,
    buffer: Arc<Buffer>,
    started: Instant,
    record: Option<Pending>,
}

impl ObservedBody {
    fn finish(&mut self, outcome: Outcome) {
        if let Some(mut record) = self.record.take() {
            record.finish(self.started, outcome);
            self.buffer.push(record);
        }
    }
}

impl HttpBody for ObservedBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let result = Pin::new(&mut self.inner).poll_frame(cx);
        match &result {
            Poll::Ready(Some(Ok(frame))) => {
                let started = self.started;
                if let Some(record) = &mut self.record
                    && let Some(data) = frame.data_ref().filter(|data| !data.is_empty())
                {
                    record.first_byte_ms.get_or_insert_with(|| started.elapsed().as_millis() as u64);
                    if let Some(tail) = &mut record.tail {
                        tail.append(data);
                    }
                }
                if self.inner.is_end_stream() {
                    self.finish(Outcome::Complete);
                }
            }
            Poll::Ready(Some(Err(_))) => self.finish(Outcome::Failed),
            Poll::Ready(None) => self.finish(Outcome::Complete),
            Poll::Pending => {}
        }
        result
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

impl Drop for ObservedBody {
    fn drop(&mut self) {
        self.finish(Outcome::Cancelled);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drain_bound_covers_full_buffer_and_replaces_oldest_entry() {
        let buffer = Buffer::default();
        buffer.enable();
        buffer.push(Pending::new("oldest".into(), None));
        let identifier = "\\".repeat(512);
        for _ in 0..CAPACITY {
            let mut pending = Pending::new(identifier.clone(), Some([255; 8]));
            pending.backend = Some(identifier.clone());
            buffer.push(pending);
        }
        let drained = buffer.drain();
        assert_eq!(drained.len(), CAPACITY);
        assert!(drained.iter().all(|record| record.model == identifier));
        assert!(serde_json::to_vec(&serde_json::json!({"records":drained})).unwrap().len() < 10 * 1024 * 1024);
        assert!(buffer.drain().is_empty());
    }

    #[test]
    fn dropping_after_the_model_is_known_records_a_pre_header_cancellation() {
        let buffer = Arc::new(Buffer::default());
        assert!(buffer.observe(None).is_none());
        buffer.enable();
        drop(buffer.observe(None).unwrap());
        let mut observation = buffer.observe(None).unwrap();
        observation.model("fixture", "/v1/chat/completions", true);
        drop(observation);
        let records = buffer.drain();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].model, "fixture");
        assert!(matches!(records[0].outcome, Outcome::Cancelled));
        assert_eq!(records[0].first_byte_ms, None);
    }
}
