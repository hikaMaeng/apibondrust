//! The model rewrite: the public alias in the JSON `model` value becomes the
//! upstream model; every other byte goes upstream as received.

use bytes::Bytes;
use std::ops::Range;

pub fn body_segments(body: Bytes, span: Option<Range<usize>>, model: &str) -> Vec<Bytes> {
    replace_segments(body, span, json_model(model))
}

pub fn json_model(model: &str) -> Bytes {
    Bytes::from(serde_json::to_vec(model).expect("string JSON is infallible"))
}

pub fn replace_segments(body: Bytes, span: Option<Range<usize>>, replacement: Bytes) -> Vec<Bytes> {
    if let Some(span) = span.filter(|span| span.start <= span.end && span.end <= body.len()) {
        if body[span.clone()] == replacement {
            return vec![body];
        }
        vec![body.slice(..span.start), replacement, body.slice(span.end..)]
    } else {
        vec![body]
    }
}

/// One piece of a rewritten body whose bytes are not in memory (a part series).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece {
    /// This byte range of the original body.
    Original(Range<usize>),
    /// These bytes instead.
    Insert(Bytes),
}

/// The rewrite of a body of `len` bytes, as ranges to copy and bytes to insert.
pub fn plan(len: usize, span: Option<Range<usize>>, model: &str) -> Vec<Piece> {
    replace_plan(len, span, json_model(model))
}

pub fn replace_plan(len: usize, span: Option<Range<usize>>, replacement: Bytes) -> Vec<Piece> {
    match span.filter(|span| span.start <= span.end && span.end <= len) {
        Some(span) => vec![Piece::Original(0..span.start), Piece::Insert(replacement), Piece::Original(span.end..len)],
        None => vec![Piece::Original(0..len)],
    }
}

/// The length of a planned body.
pub fn planned_len(pieces: &[Piece]) -> usize {
    pieces
        .iter()
        .map(|piece| match piece {
            Piece::Original(range) => range.len(),
            Piece::Insert(bytes) => bytes.len(),
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_produces_the_same_bytes_as_the_in_memory_rewrite() {
        let body = Bytes::from_static(br#"{ "model" : "alias", "x": 1 }"#);
        let span = Some(12..19);
        let expected = body_segments(body.clone(), span.clone(), "actual-model").concat();
        let pieces = plan(body.len(), span, "actual-model");
        let mut built = Vec::new();
        for piece in &pieces {
            match piece {
                Piece::Original(range) => built.extend_from_slice(&body[range.clone()]),
                Piece::Insert(bytes) => built.extend_from_slice(bytes),
            }
        }
        assert_eq!(built, expected);
        assert_eq!(planned_len(&pieces), expected.len());
    }
}
