//! A streamed piece of an answer: a dispatch event of type
//! [`crate::names::FRAGMENT`] on the request's channel, sent by the
//! worker on its work connection while it relays (`Context::emit_now`). The
//! gateway assembles fragments by sequence number.
//!
//! ```text
//! [tag u8][seq u32 LE][rest]
//! tag 1: rest is a frame: ResponseHead JSON, response headers, no body
//! tag 2: rest is body bytes
//! ```
//!
//! `seq` counts fragments from 0 (the head). Gaps may be filled by later arrivals.

use crate::frame::{self, Headers, WireError};
use crate::outcome::ResponseHead;
use bytes::Bytes;

const HEAD: u8 = 1;
const BODY: u8 = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fragment {
    Head { seq: u32, head: ResponseHead, headers: Headers },
    Body { seq: u32, bytes: Bytes },
}

impl Fragment {
    pub fn seq(&self) -> u32 {
        match self {
            Fragment::Head { seq, .. } | Fragment::Body { seq, .. } => *seq,
        }
    }

    pub fn head(seq: u32, head: &ResponseHead, headers: &Headers) -> Vec<u8> {
        Self::head_for_run([0; 16], seq, head, headers)
    }

    pub fn head_for_run(run: [u8; 16], seq: u32, head: &ResponseHead, headers: &Headers) -> Vec<u8> {
        let frame = frame::encode(head, headers, b"");
        let mut out = crate::answer_header(run, 5 + frame.len());
        out.push(HEAD);
        out.extend_from_slice(&seq.to_le_bytes());
        out.extend_from_slice(&frame);
        out
    }

    pub fn body(seq: u32, bytes: &[u8]) -> Vec<u8> {
        Self::body_for_run([0; 16], seq, bytes)
    }

    pub fn body_for_run(run: [u8; 16], seq: u32, bytes: &[u8]) -> Vec<u8> {
        let mut out = crate::answer_header(run, 5 + bytes.len());
        out.push(BODY);
        out.extend_from_slice(&seq.to_le_bytes());
        out.extend_from_slice(bytes);
        out
    }

    pub fn decode(payload: &Bytes) -> Result<Fragment, WireError> {
        if payload.len() < 5 {
            return Err(WireError("short fragment".into()));
        }
        let seq = u32::from_le_bytes([payload[1], payload[2], payload[3], payload[4]]);
        let rest = payload.slice(5..);
        match payload[0] {
            HEAD => {
                let (head, headers, _): (ResponseHead, Headers, Bytes) = frame::decode(&rest)?;
                Ok(Fragment::Head { seq, head, headers })
            }
            BODY => Ok(Fragment::Body { seq, bytes: rest }),
            other => Err(WireError(format!("unknown fragment tag {other}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn head_and_body_fragments_round_trip() {
        let head = ResponseHead { status: 200, backend: "server-b".into() };
        let headers = vec![("content-type".to_owned(), b"text/event-stream".to_vec())];
        let decoded = Fragment::decode(&Bytes::from(Fragment::head(0, &head, &headers))).unwrap();
        assert_eq!(decoded, Fragment::Head { seq: 0, head, headers });
        let decoded = Fragment::decode(&Bytes::from(Fragment::body(7, b"data: x\n\n"))).unwrap();
        assert_eq!(decoded, Fragment::Body { seq: 7, bytes: Bytes::from_static(b"data: x\n\n") });
        assert!(Fragment::decode(&Bytes::from_static(b"\x09\0\0\0\0")).is_err());
    }
}
