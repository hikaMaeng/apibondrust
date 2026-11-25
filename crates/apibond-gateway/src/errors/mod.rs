//! apibond's own errors and their native envelopes (the original `error`).

use apibond_config::Api;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    pub status: u16,
    pub message: String,
}

impl ApiError {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        ApiError { status, message: message.into() }
    }
}

pub fn failure(status: u16, message: impl Into<String>) -> ApiError {
    ApiError::new(status, message)
}

/// The envelope of the family the client speaks.
pub fn error(api: Api, e: ApiError) -> Response {
    let code = StatusCode::from_u16(e.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let kind = match e.status {
        401 => "authentication_error",
        404 => "not_found_error",
        413 => "request_too_large",
        429 | 503 => "overloaded_error",
        _ => "invalid_request_error",
    };
    let payload = if api == Api::Anthropic { json!({"type":"error","error":{"type":kind,"message":e.message}}) } else { json!({"error":{"type":kind,"message":e.message,"code":e.status}}) };
    (code, axum::Json(payload)).into_response()
}
