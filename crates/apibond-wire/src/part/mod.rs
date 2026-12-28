//! One piece of a large request body: a claimable event on
//! [`crate::names::PART_CHANNEL`] (the user's chunk series).
//!
//! A body larger than one event may carry (16 MiB, B13) is cut into parts.
//! Each part says which series it belongs to, its index, how many parts the
//! series has and the whole length, so whichever worker takes a part can
//! store it on its own; parts may arrive in any order, on any event server,
//! interleaved with other events. The call that needs the body names the
//! series ([`crate::BodyRef::Series`]).

use crate::frame::{self, Headers, WireError};
use bytes::Bytes;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartHead {
    pub series: String,
    pub index: u32,
    pub count: u32,
    /// The whole body's length.
    pub total: u64,
}

impl PartHead {
    /// An empty request is always inline. This otherwise unused PART
    /// signals that the gateway abandoned an uncommitted series.
    pub fn abort(series: String) -> Self {
        Self { series, index: 0, count: 1, total: 0 }
    }

    pub fn is_abort(&self, bytes: &[u8]) -> bool {
        self.total == 0 && self.index == 0 && self.count == 1 && bytes.is_empty()
    }

    pub fn encode(&self, bytes: &[u8]) -> Vec<u8> {
        frame::encode(self, &Headers::new(), bytes)
    }

    pub fn decode(payload: &Bytes) -> Result<(PartHead, Bytes), WireError> {
        let (head, _, bytes): (PartHead, Headers, Bytes) = frame::decode(payload)?;
        if head.count == 0 || head.index >= head.count {
            return Err(WireError("part index outside its series".into()));
        }
        valid_series(&head.series)?;
        Ok((head, bytes))
    }

    /// Cuts `body` into parts of at most `part_bytes`: `(index, range)`.
    pub fn cut(len: usize, part_bytes: usize) -> Vec<std::ops::Range<usize>> {
        let part_bytes = part_bytes.max(1);
        (0..len.div_ceil(part_bytes).max(1)).map(|index| index * part_bytes..((index + 1) * part_bytes).min(len)).collect()
    }
}

/// A series id names a directory on the worker: letters, digits, `-` only.
pub fn valid_series(id: &str) -> Result<(), WireError> {
    if id.is_empty() || id.len() > 64 || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
        return Err(WireError("series id must be 1..64 ASCII letters, digits or '-'".into()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abort_round_trips_without_confusing_empty_part_data() {
        let abort = PartHead::abort("0123".into());
        let (head, bytes) = PartHead::decode(&Bytes::from(abort.encode(&[]))).unwrap();
        assert!(head.is_abort(&bytes));
        assert!(!head.is_abort(b"x"));
        assert!(!PartHead { total: 42, ..head }.is_abort(&[]));
    }

    #[test]
    fn cutting_covers_the_body_exactly() {
        assert_eq!(PartHead::cut(10, 4), vec![0..4, 4..8, 8..10]);
        assert_eq!(PartHead::cut(8, 4), vec![0..4, 4..8]);
        assert_eq!(PartHead::cut(0, 4), vec![0..0]);
    }

    #[test]
    fn parts_round_trip_and_bad_ones_are_rejected() {
        let head = PartHead { series: "0190-abc".into(), index: 1, count: 3, total: 9 };
        let payload = Bytes::from(head.encode(b"abc"));
        assert_eq!(PartHead::decode(&payload).unwrap(), (head, Bytes::from_static(b"abc")));
        for bad in [PartHead { series: "../x".into(), index: 0, count: 1, total: 1 }, PartHead { series: "a".into(), index: 3, count: 3, total: 1 }] {
            assert!(PartHead::decode(&Bytes::from(bad.encode(b""))).is_err());
        }
    }
}
