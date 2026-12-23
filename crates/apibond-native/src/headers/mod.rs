//! Header filtering, as the original proxy does it.
//!
//! * Always dropped: hop-by-hop headers, `host`, `content-length` and every
//!   header the `connection` header nominates.
//! * Dropped from requests too: inbound credentials, the session headers
//!   apibond reads, and every `x-apibond-*` control header.

use axum::http::HeaderMap;

pub fn clean_headers(source: &HeaderMap, request: bool) -> HeaderMap {
    let nominated = source.get_all("connection").iter().filter_map(|v| v.to_str().ok()).flat_map(|s| s.split(',')).map(|s| s.trim().to_ascii_lowercase()).collect::<Vec<_>>();
    let mut result = HeaderMap::new();
    for (name, value) in source {
        let n = name.as_str();
        if matches!(n, "connection" | "keep-alive" | "proxy-authenticate" | "proxy-authorization" | "te" | "trailer" | "transfer-encoding" | "upgrade" | "host" | "content-length")
            || nominated.iter().any(|x| x == n)
        {
            continue;
        }
        if n == "x-modu-token" || n == "x-apibond-modu-proof" {
            continue;
        }
        if request && (matches!(n, "authorization" | "x-api-key" | "api-key" | "x-session-id" | "x-claude-code-session-id" | "x-codex-session-id") || n.starts_with("x-apibond-")) {
            continue;
        }
        result.append(name.clone(), value.clone());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nominated_hop_headers_and_credentials_are_dropped() {
        let mut h = HeaderMap::new();
        h.insert("connection", "x-secret-hop".parse().unwrap());
        h.insert("x-secret-hop", "remove".parse().unwrap());
        h.insert("authorization", "Bearer k".parse().unwrap());
        h.insert("x-apibond-model", "m".parse().unwrap());
        h.insert("x-claude-code-agent-id", "kept".parse().unwrap());
        let cleaned = clean_headers(&h, true);
        assert_eq!(cleaned.len(), 1);
        assert!(cleaned.contains_key("x-claude-code-agent-id"));
        let response = clean_headers(&h, false);
        assert!(response.contains_key("authorization") && !response.contains_key("x-secret-hop"));
    }
}
