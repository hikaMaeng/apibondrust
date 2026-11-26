//! The terminal result of a call ([`Outcome`]): a dispatch event of type
//! [`crate::names::OUTCOME`] on the request's answer channel, registered by
//! the worker with its completion (one step), after the fragments on the
//! same connection.
//!
//! Like the fragments it reaches only a gateway subscribed at that instant.
//! A gateway that was away gets no result and answers the client by its own
//! limits (504 before the answer started, a cut body after); keeping
//! results across that is not the event servers' job.

use crate::frame::{self, Headers, WireError};
use bytes::Bytes;
use serde::{Deserialize, Serialize};

/// The status line of an upstream response and the backend that produced it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResponseHead {
    pub status: u16,
    pub backend: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Head {
    Complete { status: u16, backend: String },
    End { fragments: u32 },
    Abort { fragments: u32, message: String },
    Fail { status: u16, message: String },
    Status,
}

/// What a call came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The whole upstream response, small enough for one event: no fragments came before.
    Complete { head: ResponseHead, headers: Headers, body: Bytes },
    /// The response was streamed: `fragments` fragments (head first) came before this.
    End { fragments: u32 },
    /// The stream broke after `fragments` fragments (upstream error, idle timeout, cancel).
    Abort { fragments: u32, message: String },
    /// Nothing was relayed: apibond's own error, answered with its error envelope and status.
    Fail { status: u16, message: String },
    /// The router's state as JSON (`GET /status`).
    Status(Bytes),
}

impl Outcome {
    pub fn fail(status: u16, message: impl Into<String>) -> Self {
        Outcome::Fail { status, message: message.into() }
    }

    pub fn encode(&self) -> Vec<u8> {
        let none = Vec::new();
        match self {
            Outcome::Complete { head, headers, body } => frame::encode(&Head::Complete { status: head.status, backend: head.backend.clone() }, headers, body),
            Outcome::End { fragments } => frame::encode(&Head::End { fragments: *fragments }, &none, b""),
            Outcome::Abort { fragments, message } => frame::encode(&Head::Abort { fragments: *fragments, message: message.clone() }, &none, b""),
            Outcome::Fail { status, message } => frame::encode(&Head::Fail { status: *status, message: message.clone() }, &none, b""),
            Outcome::Status(json) => frame::encode(&Head::Status, &none, json),
        }
    }

    pub fn decode(payload: &Bytes) -> Result<Outcome, WireError> {
        let (head, headers, body): (Head, Headers, Bytes) = frame::decode(payload)?;
        Ok(match head {
            Head::Complete { status, backend } => Outcome::Complete { head: ResponseHead { status, backend }, headers, body },
            Head::End { fragments } => Outcome::End { fragments },
            Head::Abort { fragments, message } => Outcome::Abort { fragments, message },
            Head::Fail { status, message } => Outcome::Fail { status, message },
            Head::Status => Outcome::Status(body),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_outcome_round_trips() {
        let cases = [
            Outcome::Complete { head: ResponseHead { status: 429, backend: "server-a".into() }, headers: vec![("retry-after".into(), b"3".to_vec())], body: Bytes::from_static(b"native error bytes") },
            Outcome::End { fragments: 12 },
            Outcome::Abort { fragments: 3, message: "upstream body idle timeout".into() },
            Outcome::fail(409, "state handles belong to different backends"),
            Outcome::Status(Bytes::from_static(b"{\"backends\":[]}")),
        ];
        for outcome in cases {
            let payload = Bytes::from(outcome.encode());
            assert_eq!(Outcome::decode(&payload).unwrap(), outcome);
        }
    }
}
