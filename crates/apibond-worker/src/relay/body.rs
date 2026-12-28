//! The upstream request body: the call event's own body, or a stored part
//! series, with the model rewrite applied while streaming. Nothing is
//! reassembled: use shared byte slices or read spill files on demand.

use crate::parts::{Part, Series};
use crate::routing::RouteError;
use apibond_native::rewrite::{Piece, json_model, planned_len, replace_plan, replace_segments};
use bytes::Bytes;
use std::io;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

/// One upstream write, as the original proxy cuts it.
pub const QUANTUM: usize = 64 * 1024;

pub enum Source {
    Inline(Bytes),
    Series(Series),
}

/// The body to send and its exact length.
pub fn build(source: Source, span: Option<(usize, usize)>, rewrite_to: Option<&str>, multipart: bool) -> (reqwest::Body, u64) {
    let span = span.map(|(start, end)| start..end);
    let replacement = rewrite_to.map(|model| if multipart { Bytes::copy_from_slice(model.as_bytes()) } else { json_model(model) });
    match source {
        Source::Inline(bytes) => {
            let chunks = match replacement {
                Some(model) => replace_segments(bytes, span, model),
                None => vec![bytes],
            };
            from_chunks(chunks)
        }
        Source::Series(series) => {
            let len = series.len as usize;
            let pieces = match replacement {
                Some(model) => replace_plan(len, span, model),
                None => vec![Piece::Original(0..len)],
            };
            let total = planned_len(&pieces) as u64;
            (reqwest::Body::wrap_stream(series_stream(series, pieces)), total)
        }
    }
}

pub fn batch(source: Source, models: impl IntoIterator<Item = ((usize, usize), impl AsRef<str>)>) -> Result<(reqwest::Body, u64), RouteError> {
    let len = match &source {
        Source::Inline(bytes) => bytes.len(),
        Source::Series(series) => series.len as usize,
    };
    let mut pieces = Vec::new();
    let mut previous = 0;
    for ((start, end), model) in models {
        if start < previous || end < start || end > len {
            return Err(RouteError::new(400, "invalid batch model span"));
        }
        pieces.push(Piece::Original(previous..start));
        pieces.push(Piece::Insert(json_model(model.as_ref())));
        previous = end;
    }
    pieces.push(Piece::Original(previous..len));
    Ok(match source {
        Source::Inline(bytes) => from_chunks(
            pieces
                .into_iter()
                .map(|piece| match piece {
                    Piece::Original(range) => bytes.slice(range),
                    Piece::Insert(value) => value,
                })
                .collect(),
        ),
        Source::Series(series) => {
            let len = planned_len(&pieces) as u64;
            (reqwest::Body::wrap_stream(series_stream(series, pieces)), len)
        }
    })
}

fn from_chunks(chunks: Vec<Bytes>) -> (reqwest::Body, u64) {
    let len = chunks.iter().map(Bytes::len).sum::<usize>() as u64;
    if chunks.len() == 1 && chunks[0].len() <= QUANTUM {
        return (reqwest::Body::from(chunks.into_iter().next().unwrap_or_default()), len);
    }
    let stream = async_stream::stream! {
        let mut count = 0usize;
        for mut chunk in chunks {
            while !chunk.is_empty() {
                let n = QUANTUM.min(chunk.len());
                yield Ok::<_, io::Error>(chunk.split_to(n));
                count += 1;
                if count.is_multiple_of(4) {
                    tokio::task::yield_now().await;
                }
            }
        }
    };
    (reqwest::Body::wrap_stream(stream), len)
}

/// The bytes of `pieces`, retaining exact offsets across part boundaries.
pub(super) fn series_stream(series: Series, pieces: Vec<Piece>) -> impl futures_util::Stream<Item = io::Result<Bytes>> + Send + 'static {
    async_stream::try_stream! {
        // Where each part starts in the whole body.
        let mut starts = Vec::with_capacity(series.parts.len());
        let mut at = 0u64;
        for (_, len) in &series.parts {
            starts.push(at);
            at += len;
        }
        for piece in pieces {
            match piece {
                Piece::Insert(bytes) => yield bytes,
                Piece::Original(range) => {
                    let (mut position, end) = (range.start as u64, range.end as u64);
                    while position < end {
                        let index = starts.partition_point(|start| *start <= position) - 1;
                        let (part, part_len) = &series.parts[index];
                        let part_end = (starts[index] + part_len).min(end);
                        let path = match part {
                            Part::File(path) => path,
                            Part::Memory(data) => {
                                let from = (position - starts[index]) as usize;
                                let to = (part_end - starts[index]) as usize;
                                yield data.slice(from..to);
                                position = part_end;
                                continue;
                            }
                        };
                        let mut file = tokio::fs::File::open(path).await?;
                        file.seek(io::SeekFrom::Start(position - starts[index])).await?;
                        while position < part_end {
                            let want = QUANTUM.min((part_end - position) as usize);
                            let mut buffer = vec![0u8; want];
                            file.read_exact(&mut buffer).await?;
                            position += want as u64;
                            yield Bytes::from(buffer);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;

    #[tokio::test]
    async fn memory_rewrites_cross_part_boundaries_and_release_on_cancellation() {
        use crate::parts::PartStore;
        use apibond_wire::PartHead;
        use std::time::{Duration, Instant};
        let root = std::env::temp_dir().join(format!("apibond-memory-body-{}", std::process::id()));
        let store = PartStore::with_budget(root, Duration::from_secs(60), 65536);
        let data = br#"{"model":"bonded-model","messages":[]}"#;
        let parts: Vec<_> = data.chunks(5).collect();
        for id in ["stream", "cancel"] {
            for (index, b) in parts.iter().enumerate().rev() {
                let head = PartHead { series: id.into(), index: index as u32, count: parts.len() as u32, total: data.len() as u64 };
                store.put(&head, &Bytes::copy_from_slice(b)).await.unwrap();
            }
            let series = store.wait(id, parts.len() as u32, data.len() as u64, Instant::now() + Duration::from_secs(1)).await.unwrap();
            let pieces = replace_plan(data.len(), Some(9..23), json_model("actual-model"));
            let mut stream = Box::pin(series_stream(series, pieces));
            if id == "stream" {
                let mut built = Vec::new();
                while let Some(chunk) = stream.next().await {
                    built.extend_from_slice(&chunk.unwrap());
                }
                assert_eq!(built, br#"{"model":"actual-model","messages":[]}"#);
            } else {
                assert!(stream.next().await.unwrap().is_ok());
                assert!(store.reserved_bytes() > 0);
            }
            drop(stream);
            assert_eq!(store.reserved_bytes(), 0);
        }
    }

    #[tokio::test]
    async fn a_series_body_with_a_rewrite_equals_the_in_memory_one() {
        let dir = std::env::temp_dir().join(format!("apibond-body-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let body = format!("{{\"model\":\"bonded-model\",\"data\":\"{}\"}}", "A".repeat(200_000));
        let mut parts = Vec::new();
        for (index, chunk) in body.as_bytes().chunks(70_001).enumerate() {
            let path = dir.join(format!("{index}.part"));
            std::fs::write(&path, chunk).unwrap();
            parts.push((Part::File(path), chunk.len() as u64));
        }
        let span = (9, 23);
        let expected = body.replace("\"bonded-model\"", "\"actual-model\"");
        let pieces = replace_plan(body.len(), Some(span.0..span.1), json_model("actual-model"));
        let mut stream = Box::pin(series_stream(Series { parts, len: body.len() as u64 }, pieces));
        let mut built = Vec::new();
        while let Some(chunk) = stream.next().await {
            built.extend_from_slice(&chunk.unwrap());
        }
        assert_eq!(String::from_utf8(built).unwrap(), expected);
    }
}
