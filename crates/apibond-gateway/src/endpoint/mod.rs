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
    pub multipart_model: bool,
    pub model_optional: bool,
    /// The response creates state whose id is recorded.
    pub observe: bool,
    pub raw_allowed: bool,
    /// The URL names a resource id (routed by its owner).
    pub opaque_url: bool,
}

pub fn endpoint(method: &Method, path: &str, headers: &HeaderMap) -> Result<Endpoint, ApiError> {
    let post = *method == Method::POST;
    let get = *method == Method::GET;
    let delete = *method == Method::DELETE;
    let base = Endpoint { api: Api::Openai, json: post, upload: false, multipart_model: false, model_optional: false, observe: false, raw_allowed: false, opaque_url: false };
    let resource = Endpoint { json: false, model_optional: true, opaque_url: true, ..base };
    let collection = Endpoint { json: false, model_optional: true, ..base };
    if path == "/v1/chat/completions" {
        if post {
            return Ok(Endpoint { raw_allowed: true, observe: true, ..base });
        }
        if get {
            return Ok(collection);
        }
    }
    if let Some(rest) = path.strip_prefix("/v1/chat/completions/") {
        match rest.split('/').collect::<Vec<_>>().as_slice() {
            [_] if get || post || delete => return Ok(Endpoint { json: post, ..resource }),
            [_, "messages"] if get => return Ok(resource),
            _ => {}
        }
    }
    if path == "/v1/embeddings" && post {
        return Ok(Endpoint { api: Api::Embeddings, ..base });
    }
    if matches!(path, "/v1/messages" | "/v1/messages/count_tokens") && post {
        return Ok(Endpoint { api: Api::Anthropic, raw_allowed: path == "/v1/messages", observe: path == "/v1/messages", ..base });
    }
    if path == "/v1/messages/batches" && (post || get) {
        return Ok(Endpoint { api: Api::Anthropic, json: post, observe: post, ..collection });
    }
    if let Some(rest) = path.strip_prefix("/v1/messages/batches/") {
        match rest.split('/').collect::<Vec<_>>().as_slice() {
            [_] if get || delete => return Ok(Endpoint { api: Api::Anthropic, ..resource }),
            [_, "results"] if get => return Ok(Endpoint { api: Api::Anthropic, ..resource }),
            [_, "cancel"] if post => return Ok(Endpoint { api: Api::Anthropic, ..resource }),
            _ => {}
        }
    }
    if path == "/v1/responses" && post {
        return Ok(Endpoint { api: Api::Responses, model_optional: true, observe: true, ..base });
    }
    if matches!(path, "/v1/responses/compact" | "/v1/responses/input_tokens") && post {
        return Ok(Endpoint { api: Api::Responses, model_optional: path.ends_with("/input_tokens"), ..base });
    }
    if let Some(rest) = path.strip_prefix("/v1/responses/") {
        match rest.split('/').collect::<Vec<_>>().as_slice() {
            [_] if get || delete => return Ok(Endpoint { api: Api::Responses, ..resource }),
            [_, "input_items"] if get => return Ok(Endpoint { api: Api::Responses, ..resource }),
            [_, "cancel"] if post => return Ok(Endpoint { api: Api::Responses, ..resource }),
            _ => {}
        }
    }
    if path == "/v1/conversations" && post {
        return Ok(Endpoint { api: Api::Responses, model_optional: true, observe: true, ..base });
    }
    if let Some(rest) = path.strip_prefix("/v1/conversations/") {
        match rest.split('/').collect::<Vec<_>>().as_slice() {
            [_] if get || post || delete => return Ok(Endpoint { api: Api::Responses, json: post, ..resource }),
            [_, "items"] if get || post => return Ok(Endpoint { api: Api::Responses, json: post, observe: post, ..resource }),
            [_, "items", id] if (get || delete) && !id.is_empty() && valid_resource(id) => return Ok(Endpoint { api: Api::Responses, ..resource }),
            _ => {}
        }
    }
    if path == "/v1/uploads" && post {
        return Ok(Endpoint { model_optional: true, observe: true, ..base });
    }
    if let Some(rest) = path.strip_prefix("/v1/uploads/") {
        match rest.split('/').collect::<Vec<_>>().as_slice() {
            [_, "parts"] if post => return Ok(Endpoint { upload: true, observe: true, ..resource }),
            [_, "complete"] if post => return Ok(Endpoint { json: true, observe: true, ..resource }),
            [_, "cancel"] if post => return Ok(resource),
            _ => {}
        }
    }
    if path == "/v1/files" || path.starts_with("/v1/files/") {
        let explicit = header(headers, "x-apibond-api")?;
        let anth = headers.contains_key("anthropic-version") || headers.contains_key("anthropic-beta");
        let api = match (explicit.as_deref(), anth) {
            (Some("openai") | None, false) => Api::Openai,
            (Some("anthropic"), _) | (None, true) => Api::Anthropic,
            _ => return Err(failure(400, "invalid x-apibond-api or conflicting provider headers")),
        };
        let rest = path.strip_prefix("/v1/files/");
        let valid = if let Some(rest) = rest {
            match rest.split('/').collect::<Vec<_>>().as_slice() {
                [_] => get || delete,
                [_, "content"] => get,
                _ => false,
            }
        } else {
            post || get
        };
        if valid {
            return Ok(Endpoint { api, upload: post, observe: post, opaque_url: rest.is_some(), ..collection });
        }
    }
    if post && path == "/v1/music/generations" {
        return Ok(Endpoint { api: Api::Music, observe: true, ..base });
    }
    if let Some(rest) = path.strip_prefix("/v1/music/generations/") {
        match rest.split_once('/') {
            None if get && valid_resource(rest) => return Ok(Endpoint { api: Api::Music, ..resource }),
            Some((id, "events" | "content" | "stream")) if get && valid_resource(id) => return Ok(Endpoint { api: Api::Music, ..resource }),
            Some((id, "cancel")) if post && valid_resource(id) => return Ok(Endpoint { api: Api::Music, ..resource }),
            _ => {}
        }
    }
    if post && path == "/v1/videos" {
        let multipart =
            headers.get("content-type").and_then(|value| value.to_str().ok()).and_then(|value| value.split(';').next()).is_some_and(|value| value.trim().eq_ignore_ascii_case("multipart/form-data"));
        return Ok(Endpoint { api: Api::Videos, json: !multipart, upload: multipart, multipart_model: multipart, observe: true, ..base });
    }
    if get && let Some(rest) = path.strip_prefix("/v1/videos/") {
        let id = rest.strip_suffix("/content").unwrap_or(rest);
        if valid_resource(id) {
            return Ok(Endpoint { api: Api::Videos, ..resource });
        }
    }
    if get && (path == "/v1/audio/voices" || path.strip_prefix("/v1/audio/voices/").is_some_and(valid_resource)) {
        return Ok(Endpoint { api: Api::Speech, ..collection });
    }
    if let Some(rest) = path.strip_prefix("/v1/audio/speech/") {
        match rest.split_once('/') {
            None if get && valid_resource(rest) => return Ok(Endpoint { api: Api::Speech, ..resource }),
            Some((id, "cancel")) if post && valid_resource(id) => return Ok(Endpoint { api: Api::Speech, ..resource }),
            _ => {}
        }
    }
    if post && matches!(path, "/v1/completions" | "/v1/audio/speech" | "/v1/images/generations") {
        return Ok(Endpoint { model_optional: path == "/v1/images/generations", ..base });
    }
    if post && matches!(path, "/v1/audio/transcriptions" | "/v1/audio/translations" | "/v1/images/edits" | "/v1/images/variations") {
        // Image edits also accept JSON for references to existing images.
        if path == "/v1/images/edits"
            && headers.get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|v| v.split(';').next().is_some_and(|t| t.trim().eq_ignore_ascii_case("application/json")))
        {
            return Ok(Endpoint { model_optional: true, ..base });
        }
        return Ok(Endpoint { upload: true, multipart_model: true, model_optional: path.starts_with("/v1/images/"), ..collection });
    }
    Err(failure(404, "unsupported API path or method"))
}

fn valid_resource(id: &str) -> bool {
    !id.is_empty() && apibond_config::valid_id(id).is_ok() && id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

/// The first resource segment follows a collection, except for nested Chat and Batches.
pub fn resource_id(path: &str) -> Result<String, ApiError> {
    let index = if path.starts_with("/v1/chat/completions/") || path.starts_with("/v1/messages/batches/") || path.starts_with("/v1/audio/speech/") || path.starts_with("/v1/music/generations/") {
        4
    } else {
        3
    };
    let id = path.split('/').nth(index).filter(|s| valid_resource(s)).ok_or_else(|| failure(400, "invalid resource ID"))?;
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
        assert_eq!(endpoint(&Method::GET, "/v1/files", &h).unwrap().api, Api::Openai);
        for bad in ["/v1/responses/..", "/v1/responses/%2e%2e", "/v1/responses/a%5cb"] {
            assert_eq!(resource_id(bad).unwrap_err().status, 400, "{bad}");
        }
    }
}
