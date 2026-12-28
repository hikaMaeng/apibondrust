use super::Pending;
use crate::errors::{ApiError, failure};
use axum::body::Body;
use bytes::{Bytes, BytesMut};

/// A known length has already passed the byte limit and memory admission.
/// Append directly to the final inspection buffer, including for multipart.
/// A one-frame body can be retained as-is.
pub(crate) async fn collect_known(body: Body, len: usize, idle_ms: Option<u64>, mut prefetch: Option<&mut Pending>) -> Result<Bytes, ApiError> {
    let mut input = Known::new(body, len, idle_ms);
    while let Some(data) = input.next().await? {
        if let Some(series) = &mut prefetch {
            series.stage(data).await?;
        }
    }
    input.finish()
}

pub(crate) struct Known {
    input: axum::body::BodyDataStream,
    idle_ms: Option<u64>,
    len: usize,
    buffer: BytesMut,
    single: Option<Bytes>,
    reads: usize,
}

impl Known {
    pub(crate) fn new(body: Body, len: usize, idle_ms: Option<u64>) -> Self {
        Self { input: body.into_data_stream(), idle_ms, len, buffer: BytesMut::new(), single: None, reads: 0 }
    }

    pub(crate) async fn next(&mut self) -> Result<Option<&[u8]>, ApiError> {
        while let Some(chunk) = super::next_frame(&mut self.input, self.idle_ms).await? {
            if chunk.is_empty() {
                continue;
            }
            if self.single.is_some() || chunk.len() > self.len - self.buffer.len() {
                return Err(length_error());
            }
            self.reads += 1;
            if self.reads.is_multiple_of(4) {
                tokio::task::yield_now().await;
            }
            if chunk.len() == self.len {
                return Ok(Some(self.single.insert(chunk)));
            }
            if self.buffer.is_empty() {
                self.buffer = BytesMut::with_capacity(self.len);
            }
            self.buffer.extend_from_slice(&chunk);
            return Ok(Some(&self.buffer));
        }
        Ok(None)
    }

    pub(crate) fn finish(self) -> Result<Bytes, ApiError> {
        let data = self.single.unwrap_or_else(|| self.buffer.freeze());
        if data.len() != self.len {
            return Err(length_error());
        }
        Ok(data)
    }
}

pub(super) fn length_error() -> ApiError {
    failure(400, "request body length differs from Content-Length")
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::stream;
    use std::io;

    fn frames(items: &[&'static [u8]]) -> Body {
        Body::from_stream(stream::iter(items.iter().copied().map(|b| Ok::<_, io::Error>(Bytes::from_static(b))).collect::<Vec<_>>()))
    }

    #[tokio::test]
    async fn known_length_handles_frames_and_reuses_contiguous_storage() {
        let input = Bytes::from_static(b"{\"model\":\"m\"}");
        let single = collect_known(Body::from(input.clone()), input.len(), None, None).await.unwrap();
        assert_eq!(single.as_ptr(), input.as_ptr());
        let fragmented = frames(&[b"", b"{", b"\"model", b"\":", b"\"m\"", b"}", b""]);
        assert_eq!(collect_known(fragmented, input.len(), Some(500), None).await.unwrap(), input);
        assert!(collect_known(Body::empty(), 0, None, None).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn declared_length_is_enforced_in_both_directions() {
        for chunks in [&[b"ab".as_slice()][..], &[b"abc".as_slice(), b"d"][..], &[b"abcd".as_slice()][..]] {
            assert_eq!(collect_known(frames(chunks), 3, None, None).await.unwrap_err().status, 400);
        }
    }

    #[tokio::test]
    async fn idle_and_transport_errors_are_distinct() {
        let stalled = Body::from_stream(stream::pending::<Result<Bytes, io::Error>>());
        assert_eq!(collect_known(stalled, 1, Some(5), None).await.unwrap_err().status, 408);
        let broken = Body::from_stream(stream::iter([Ok(Bytes::from_static(b"a")), Err(io::Error::other("broken body"))]));
        assert_eq!(collect_known(broken, 2, None, None).await.unwrap_err().status, 400);
    }
}
