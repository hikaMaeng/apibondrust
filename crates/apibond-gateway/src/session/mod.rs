//! The session id: read in the original precedence, issued when absent.
//!
//! Precedence: `x-apibond-session-id`, `x-session-id`, then Claude Code's
//! root session scoped by agent, then `x-codex-session-id`; the JSON
//! `metadata.session_id` (and the user fallback) come after the headers.
//! A request that carries none gets a new id here (the user's concept: the
//! proxy issues it and puts it in the event payload), returned to the
//! client in `x-apibond-session-id` so its next call stays on the backend.

use crate::errors::{ApiError, failure};
use apibond_config::valid_id;
use axum::http::HeaderMap;
use bytes::Bytes;
use sha2::{Digest, Sha256};

/// The one value of header `name`, validated as an id. Duplicates are refused.
pub fn header(headers: &HeaderMap, name: &str) -> Result<Option<String>, ApiError> {
    let mut values = headers.get_all(name).iter();
    let Some(v) = values.next() else { return Ok(None) };
    if values.next().is_some() {
        return Err(failure(400, format!("duplicate {name}")));
    }
    let value = v.to_str().map_err(|_| failure(400, format!("invalid {name}")))?;
    valid_id(value).map_err(|e| failure(400, e))?;
    Ok(Some(value.to_string()))
}

/// The session id the request headers name.
pub fn from_headers(headers: &HeaderMap) -> Result<Option<String>, ApiError> {
    for name in ["x-apibond-session-id", "x-session-id"] {
        if let Some(v) = header(headers, name)? {
            return Ok(Some(v));
        }
    }
    if let Some(root) = header(headers, "x-claude-code-session-id")? {
        // Claude Code shares the root session across independent agent histories.
        // Scope each agent's affinity to that root, never to its parent agent.
        if let Some(agent) = header(headers, "x-claude-code-agent-id")? {
            let key = serde_json::to_vec(&(root, agent)).expect("strings serialize");
            return Ok(Some(format!("claude-agent:{:x}", Bytes::copy_from_slice(&Sha256::digest(key)))));
        }
        return Ok(Some(root));
    }
    header(headers, "x-codex-session-id")
}

/// A new session id.
pub fn issue() -> String {
    format!("apibond-{}", ruvent_contract::EventId::new_v7())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precedence_and_agent_scoping() {
        let mut h = HeaderMap::new();
        h.insert("x-claude-code-session-id", "root".parse().unwrap());
        h.insert("x-claude-code-agent-id", "a".parse().unwrap());
        let agent = from_headers(&h).unwrap().unwrap();
        assert!(agent.starts_with("claude-agent:"));
        h.insert("x-session-id", "explicit".parse().unwrap());
        assert_eq!(from_headers(&h).unwrap().as_deref(), Some("explicit"));
        h.append("x-session-id", "twice".parse().unwrap());
        assert_eq!(from_headers(&h).unwrap_err().status, 400);
        assert_ne!(issue(), issue());
        valid_id(&issue()).unwrap();
    }
}
