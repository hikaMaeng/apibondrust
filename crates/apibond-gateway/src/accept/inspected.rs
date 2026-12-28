use super::Pending;
use crate::errors::{ApiError, failure};
use axum::body::Body;
use bytes::{Bytes, BytesMut};

/// A known length has already passed the byte limit and memory admission.
/// Append directly to the final inspection buffer, including for multipart.
/// A one-frame body can be retained as-is.
pub(crate) async fn collect_known(body: Body, len: usize, idle_ms: Option<u64>, mut prefetch: Option<&mut Pending>) -> Result<Bytes, ApiError> {
    let mut input = body.into_data_stream();
    let mut buffer = BytesMut::new();
    let mut single = None;
    let mut seen = 0usize;
    let mut reads = 0usize;
    while let Some(chunk) = super::next_frame(&mut input, idle_ms).await? {
        if chunk.is_empty() {
            continue;
        }
        if chunk.len() > len - seen {
            return Err(length_error());
        }
        seen += chunk.len();
        let data: &[u8] = if chunk.len() == len {
            single.insert(chunk)
        } else {
            if buffer.is_empty() {
                buffer = BytesMut::with_capacity(len);
            }
            buffer.extend_from_slice(&chunk);
            buffer.as_ref()
        };
        if let Some(series) = &mut prefetch {
            series.stage(data).await?;
        }
        reads += 1;
        if reads.is_multiple_of(4) {
            tokio::task::yield_now().await;
        }
    }
    if seen != len {
        return Err(length_error());
    }
    Ok(single.unwrap_or_else(|| buffer.freeze()))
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
