//! A client request as a claimable event on [`crate::names::CALL_CHANNEL`].
//!
//! The gateway owns the HTTP surface: it authenticates, classifies the
//! endpoint, accepts and inspects the body, and resolves the session id
//! (issuing one when the client sent none). Everything the worker needs to
//! route at the moment it starts the call travels in [`CallHead`]; the
//! request headers (already cleaned of hop-by-hop and inbound credentials)
//! travel in the header block, and the body is the frame's body — or, when
//! it is larger than one event may carry, a reference to a chunk series
//! ([`BodyRef::Series`], see [`crate::part`]).

use crate::Api;
use crate::frame::{self, Headers, WireError};
use bytes::Bytes;
use serde::{Deserialize, Serialize};

/// Where the request body is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BodyRef {
    /// The frame's body is the request body.
    Inline,
    /// The body was sent as `count` parts of series `id`, `len` bytes in all.
    Series { id: String, count: u32, len: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallHead {
    pub method: String,
    /// Path and query exactly as received (`/v1/...?...`).
    pub path_query: String,
    pub api: Api,
    /// The response creates state whose id the worker records (Responses creation, file upload).
    pub observe: bool,
    /// The body is forwarded untouched (no model rewrite).
    pub raw: bool,
    /// The resource id of an opaque resource URL (`/v1/responses/{id}`, `/v1/files/{id}`).
    pub resource: Option<String>,
    /// Hex SHA-256 of the inbound credential; all zeros without inbound auth.
    pub scope: String,
    /// The public model: `x-apibond-model` or the JSON `model`.
    pub alias: Option<String>,
    pub session: Option<String>,
    /// `x-apibond-backend`.
    pub explicit: Option<String>,
    pub previous: Option<String>,
    pub files: Vec<String>,
    pub untracked_state: bool,
    /// Byte range of the JSON `model` value in the body, for the rewrite.
    pub model_span: Option<(usize, usize)>,
    pub body: BodyRef,
    /// How long the gateway waits for the answer; the worker stops waiting
    /// for capacity or for the body's parts after it.
    pub deadline_ms: u64,
    /// The channel the answer goes to ([`crate::names::answer_channel`]).
    /// It also names the request in a cancel.
    pub answer: String,
}

impl CallHead {
    pub fn encode(&self, headers: &Headers, body: &[u8]) -> Vec<u8> {
        frame::encode(self, headers, body)
    }

    pub fn decode(payload: &Bytes) -> Result<(CallHead, Headers, Bytes), WireError> {
        frame::decode(payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_round_trips_with_its_series_reference() {
        let head = CallHead {
            method: "POST".into(),
            path_query: "/v1/chat/completions?x=1".into(),
            api: Api::Openai,
            observe: false,
            raw: false,
            resource: None,
            scope: "00".repeat(32),
            alias: Some("bonded-model".into()),
            session: Some("s".into()),
            explicit: None,
            previous: None,
            files: vec!["file_a".into()],
            untracked_state: false,
            model_span: Some((9, 23)),
            body: BodyRef::Series { id: "series-1".into(), count: 3, len: 10_000_000 },
            deadline_ms: 1000,
            answer: crate::names::answer_channel("0190d2a4-0000-7000-8000-000000000001"),
        };
        let headers = vec![("content-type".to_owned(), b"application/json".to_vec())];
        let payload = Bytes::from(head.encode(&headers, b""));
        let (decoded, decoded_headers, body) = CallHead::decode(&payload).unwrap();
        assert_eq!(decoded, head);
        assert_eq!(decoded_headers, headers);
        assert!(body.is_empty());
    }
}
