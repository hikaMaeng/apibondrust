//! The original embeddings tests' fake server (`tests/embeddings.rs` `upstream`).

use axum::{
    Router,
    body::{Bytes, to_bytes},
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct Call {
    pub path: String,
    pub headers: HeaderMap,
    pub body: Bytes,
}

pub type Calls = Arc<Mutex<Vec<Call>>>;

pub fn router(calls: Calls) -> Router {
    Router::new().route("/v1/embeddings", post(upstream)).with_state(calls)
}

async fn upstream(State(calls): State<Calls>, request: Request) -> Response {
    let path = request.uri().path_and_query().map(|p| p.as_str().to_string()).unwrap_or_default();
    let headers = request.headers().clone();
    let body = to_bytes(request.into_body(), 2 * 1024 * 1024).await.unwrap_or_default();
    calls.lock().expect("calls lock").push(Call { path, headers, body: body.clone() });
    let input: Value = serde_json::from_slice(&body).unwrap_or(json!({}));
    if input["input"] == json!([]) {
        return (StatusCode::BAD_REQUEST, [("content-type", "application/json"), ("x-native", "empty-batch")], "{\"error\":{\"message\":\"input cannot be empty\",\"type\":\"native_error\"}}")
            .into_response();
    }
    if input["input"] == "native-rate-limit" {
        return (StatusCode::TOO_MANY_REQUESTS, [("content-type", "application/json"), ("retry-after", "7")], "{ \"error\": {\"message\":\"native limit\"} }").into_response();
    }
    let count = match input["input"].as_array() {
        Some(items) if items.first().is_some_and(|v| v.is_string() || v.is_array()) => items.len(),
        _ => 1,
    };
    let data = (0..count)
        .map(|index| {
            let embedding = if input["encoding_format"] == "base64" { json!("AACAPwAAAEA=") } else { json!([index as f64 + 0.25, -0.5]) };
            json!({"object":"embedding","index":index,"embedding":embedding})
        })
        .collect::<Vec<_>>();
    (
        [("content-type", "application/json"), ("x-native", "embedding")],
        format!(" {{\"object\":\"list\",\"model\":\"upstream-embed\",\"data\":{},\"usage\":{{\"prompt_tokens\":17,\"total_tokens\":17}}}}\n", serde_json::to_string(&data).unwrap_or_default()),
    )
        .into_response()
}
