//! Ordered request forwarding for pipelined chat. The gateway withholds
//! the last part until it has checked the entire request.
use super::body::series_stream;
use crate::parts::{PartStore, Series};
use crate::routing::RouteError;
use apibond_native::rewrite::{json_model, replace_plan, replace_segments};
use apibond_wire::{Api, BodyRef, CallHead, Capability};
use bytes::Bytes;
use futures_util::{Stream, TryStreamExt};
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

pub(super) fn validate(head: &CallHead) -> Result<(), RouteError> {
    if head.api != Api::Openai
        || head.method != "POST"
        || head.path_query != "/v1/chat/completions"
        || head.raw
        || head.observe
        || head.multipart_model
        || head.model_optional
        || head.alias.as_deref().is_none_or(|s| s.is_empty() || s == apibond_config::AUTO_MODEL)
        || head.explicit.as_deref().is_some_and(str::is_empty)
        || head.session.as_deref().is_none_or(str::is_empty)
        || head.model_span.is_none()
        || head.auto_score_bps.is_some()
        || head.resource.is_some()
        || head.previous.is_some()
        || !head.files.is_empty()
        || head.untracked_state
        || !head.state.is_empty()
        || !head.capabilities.iter().all(|c| matches!(c, Capability::ImageInput | Capability::Tools | Capability::StructuredOutput))
        || !head.batch_models.is_empty()
    {
        return Err(RouteError::new(400, "invalid streaming chat route"));
    }
    Ok(())
}

#[derive(Default, Clone)]
pub(super) struct Progress(Arc<AtomicBool>);

impl Progress {
    pub fn sent(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    // HTTP may answer without ever polling the rest of the request. Mark the
    // last data frame, since an HTTP stack need not poll after Content-Length.
    fn track(&self, body: impl Stream<Item = io::Result<Bytes>> + Send + 'static, len: u64) -> reqwest::Body {
        let progress = self.clone();
        let mut remaining = len;
        let stream = body.map_ok(move |bytes| {
            remaining -= bytes.len() as u64;
            if remaining == 0 {
                progress.0.store(true, Ordering::Release);
            }
            bytes
        });
        reqwest::Body::wrap_stream(stream)
    }

    pub async fn deadline(&self, deadline: Instant) {
        tokio::time::sleep_until(deadline.into()).await;
        if self.sent() {
            std::future::pending::<()>().await;
        }
    }
}

pub(super) async fn prepare(store: Arc<PartStore>, head: &CallHead, model: &str, deadline: Instant, verified: Option<Series>) -> Result<(reqwest::Body, u64, Progress), RouteError> {
    let BodyRef::Streaming { id, count, len } = &head.body else { unreachable!() };
    let (start, end) = head.model_span.ok_or_else(|| RouteError::new(400, "missing model span"))?;
    if start >= end || end as u64 >= *len {
        return Err(RouteError::new(400, "invalid streaming model span"));
    }
    let replacement = json_model(model);
    let total = (len - (end - start) as u64).checked_add(replacement.len() as u64).ok_or_else(|| RouteError::new(400, "streaming body length overflow"))?;
    let progress = Progress::default();
    let first = if verified.is_none() { store.chunk(id, *count, *len, 0, deadline).await.map_err(|e| RouteError::new(504, e))? } else { None };
    let Some(first) = first else {
        let series = match verified {
            Some(series) => series,
            None => store.wait(id, *count, *len, deadline).await.map_err(|e| RouteError::new(504, e))?,
        };
        if series.parts.first().is_none_or(|(_, n)| *n < end as u64) {
            return Err(RouteError::new(400, "model span exceeds the first part"));
        }
        let pieces = replace_plan(series.len as usize, Some(start..end), replacement);
        return Ok((progress.track(series_stream(series, pieces), total), total, progress));
    };
    if first.get(start..end).and_then(|value| serde_json::from_slice::<String>(value).ok()).as_deref() != head.alias.as_deref() {
        return Err(RouteError::new(400, "model in first part does not match the call"));
    }
    let prefix = replace_segments(first, Some(start..end), replacement);
    let (id, count, len) = (id.clone(), *count, *len);
    let stream = async_stream::stream! {
        for bytes in prefix {
            if !bytes.is_empty() {
                yield Ok::<_, io::Error>(bytes);
            }
        }
        for index in 1..count {
            match store.chunk(&id, count, len, index, deadline).await {
                Ok(Some(bytes)) => yield Ok(bytes),
                _ => {
                    yield Err(io::Error::new(io::ErrorKind::UnexpectedEof, "incomplete streaming request body"));
                    break;
                }
            }
        }
    };
    Ok((progress.track(stream, total), total, progress))
}

#[cfg(test)]
mod tests;
