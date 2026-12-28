//! A client request as a claimable event of type [`crate::names::CALL`] on the request's own channel.
//!
//! The gateway owns the HTTP surface: it authenticates, classifies the
//! endpoint, accepts and inspects the body, and resolves the session id
//! (issuing one when the client sent none). Everything the worker needs to
//! route at the moment it starts the call travels in [`CallHead`]; the
//! request headers (already cleaned of hop-by-hop and inbound credentials)
//! travel in the header block, and the body is the frame's body — or, when
//! it is larger than one event may carry, a reference to a chunk series
//! ([`BodyRef::Series`] or [`BodyRef::Streaming`], see [`crate::part`]).

use crate::frame::{self, Headers, WireError};
use crate::{Api, Capability};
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
    /// Routing is fixed before the upload finishes. Parts may arrive before
    /// or after the call. The gateway withholds the final part until validation
    /// succeeds. A worker may send an ordered prefix while awaiting that part.
    Streaming { id: String, count: u32, len: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchModel {
    pub alias: String,
    pub span: (usize, usize),
    pub capabilities: Vec<Capability>,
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
    /// The gateway's System One score in basis points. Absent for unknown results.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_score_bps: Option<u16>,
    pub session: Option<String>,
    /// `x-apibond-backend`.
    pub explicit: Option<String>,
    pub previous: Option<String>,
    pub files: Vec<String>,
    pub untracked_state: bool,
    #[serde(default)]
    pub state: Vec<String>,
    #[serde(default)]
    pub capabilities: Vec<Capability>,
    #[serde(default)]
    pub batch_models: Vec<BatchModel>,
    #[serde(default)]
    pub model_optional: bool,
    #[serde(default)]
    pub multipart_model: bool,
    #[serde(default)]
    pub answer_runs: bool,
    /// Byte range of the JSON `model` value in the body, for the rewrite.
    pub model_span: Option<(usize, usize)>,
    pub body: BodyRef,
    /// How long the gateway waits for the answer; the worker stops waiting
    /// for capacity or for the body's parts after it.
    pub deadline_ms: u64,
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
            auto_score_bps: None,
            session: Some("s".into()),
            explicit: None,
            previous: None,
            files: vec!["file_a".into()],
            untracked_state: false,
            state: vec![],
            capabilities: vec![],
            batch_models: vec![],
            model_optional: false,
            multipart_model: false,
            answer_runs: true,
            model_span: Some((9, 23)),
            body: BodyRef::Series { id: "series-1".into(), count: 3, len: 10_000_000 },
            deadline_ms: 1000,
        };
        let headers = vec![("content-type".to_owned(), b"application/json".to_vec())];
        let payload = Bytes::from(head.encode(&headers, b""));
        let (decoded, decoded_headers, body) = CallHead::decode(&payload).unwrap();
        assert_eq!(decoded, head);
        assert_eq!(decoded_headers, headers);
        assert!(body.is_empty());
        let streaming = CallHead { body: BodyRef::Streaming { id: "series-2".into(), count: 3, len: 10_000_000 }, ..head };
        let (decoded, decoded_headers, body) = CallHead::decode(&Bytes::from(streaming.encode(&headers, b""))).unwrap();
        assert_eq!(decoded, streaming);
        assert_eq!(decoded_headers, headers);
        assert!(body.is_empty());
    }
}
