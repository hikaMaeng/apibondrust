//! The route table (the original `endpoint`): which native API a method and
//! path belong to, and how the request is treated.

use crate::errors::{ApiError, failure};
use crate::session::header;
use apibond_config::Api;
use axum::http::{HeaderMap, Method};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub api: Api,
    /// The body is JSON to inspect.
    pub json: bool,
    pub upload: bool,
    /// The response creates state whose id is recorded.
    pub observe: bool,
    pub raw_allowed: bool,
    /// The URL names a resource id (routed by its owner).
    pub opaque_url: bool,
}

pub fn endpoint(method: &Method, path: &str, headers: &HeaderMap) -> Result<Endpoint, ApiError> {
    let post = *method == Method::POST;
    let base = Endpoint { api: Api::Openai, json: post, upload: false, observe: false, raw_allowed: false, opaque_url: false };
    if path == "/v1/chat/completions" && post {
        return Ok(Endpoint { raw_allowed: true, ..base });
    }
    if path == "/v1/embeddings" && post {
        return Ok(Endpoint { api: Api::Embeddings, ..base });
    }
    if matches!(path, "/v1/messages" | "/v1/messages/count_tokens") && post {
        return Ok(Endpoint { api: Api::Anthropic, raw_allowed: path == "/v1/messages", ..base });
    }
    if path == "/v1/responses" && post {
        return Ok(Endpoint { api: Api::Responses, observe: true, ..base });
    }
    if matches!(path, "/v1/responses/compact" | "/v1/responses/input_tokens") && post {
        return Ok(Endpoint { api: Api::Responses, ..base });
    }
    if let Some(rest) = path.strip_prefix("/v1/responses/") {
        let bits = rest.split('/').collect::<Vec<_>>();
        if (bits.len() == 1 && matches!(*method, Method::GET | Method::DELETE)) || (bits.len() == 2 && ((bits[1] == "input_items" && *method == Method::GET) || (bits[1] == "cancel" && post))) {
            return Ok(Endpoint { api: Api::Responses, json: false, opaque_url: true, ..base });
        }
    }
    if path == "/v1/files" || path.starts_with("/v1/files/") {
        let explicit = header(headers, "x-apibond-api")?;
        let anth = headers.contains_key("anthropic-version") || headers.contains_key("anthropic-beta");
        let api = match (explicit.as_deref(), anth) {
            (Some("openai"), false) => Api::Openai,
            (Some("anthropic"), _) | (None, true) => Api::Anthropic,
            _ => return Err(failure(400, "files require x-apibond-api: openai|anthropic; conflicting native headers are not allowed")),
        };
        let rest = path.strip_prefix("/v1/files/");
        let valid = if let Some(rest) = rest {
            let bits = rest.split('/').collect::<Vec<_>>();
            (bits.len() == 1 && matches!(*method, Method::GET | Method::DELETE)) || (bits.len() == 2 && bits[1] == "content" && *method == Method::GET)
        } else {
            post || *method == Method::GET
        };
        if valid {
            return Ok(Endpoint { api, json: false, upload: post, observe: post, raw_allowed: false, opaque_url: rest.is_some() });
        }
    }
    Err(failure(404, "unsupported API path or method"))
}

/// The resource id of an opaque URL, checked so it cannot normalise outside the API.
pub fn resource_id(path: &str) -> Result<String, ApiError> {
    let id = path.split('/').nth(3).filter(|s| !s.is_empty()).ok_or_else(|| failure(400, "missing resource ID"))?;
    apibond_config::valid_id(id).map_err(|e| failure(400, e))?;
    if !id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')) {
        return Err(failure(400, "resource IDs must be ASCII letters, digits, underscore or hyphen"));
    }
    Ok(id.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_route_table_matches_the_original() {
        let h = HeaderMap::new();
        assert_eq!(endpoint(&Method::POST, "/v1/messages", &h).unwrap().api, Api::Anthropic);
        assert!(endpoint(&Method::POST, "/v1/responses", &h).unwrap().observe);
        assert!(endpoint(&Method::GET, "/v1/responses/resp_1/input_items", &h).unwrap().opaque_url);
        assert_eq!(endpoint(&Method::GET, "/v1/embeddings", &h).unwrap_err().status, 404);
        assert_eq!(endpoint(&Method::GET, "/v1/files", &h).unwrap_err().status, 400);
        for bad in ["/v1/responses/..", "/v1/responses/%2e%2e", "/v1/responses/a%5cb"] {
            assert_eq!(resource_id(bad).unwrap_err().status, 400, "{bad}");
        }
    }
}
