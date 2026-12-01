//! The original contract tests' fake inference server (`tests/proxy.rs` `mock`),
//! with one addition for the acceptance runs: a JSON `delay_ms` field holds
//! the answer that long (a slow inference).

use axum::{
    Router,
    body::{Body, Bytes, to_bytes},
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Clone, Debug)]
pub struct Seen {
    pub at: Instant,
    pub path: String,
    pub headers: HeaderMap,
    pub body: Bytes,
}

#[derive(Clone)]
pub struct Mock {
    pub id: String,
    pub seen: Arc<Mutex<Vec<Seen>>>,
    pub counter: Arc<AtomicUsize>,
    pub health_status: Arc<AtomicUsize>,
    pub queue_mode: Arc<AtomicUsize>,
}

impl Mock {
    pub fn new(id: &str) -> Self {
        Mock { id: id.into(), seen: Arc::default(), counter: Arc::default(), health_status: Arc::new(AtomicUsize::new(200)), queue_mode: Arc::default() }
    }

    pub fn router(&self) -> Router {
        Router::new().fallback(mock).with_state(self.clone())
    }

    pub fn calls(&self) -> usize {
        self.seen.lock().expect("seen lock").len()
    }
}

pub async fn mock(State(state): State<Mock>, request: Request) -> Response {
    let path = request.uri().path_and_query().map(|p| p.as_str().to_string()).unwrap_or_default();
    if path == "/v1/models" && request.method() == axum::http::Method::HEAD {
        return StatusCode::NO_CONTENT.into_response();
    }
    if path == "/health" {
        return StatusCode::from_u16(state.health_status.load(Ordering::Relaxed) as u16).unwrap_or(StatusCode::OK).into_response();
    }
    if path == "/queue" {
        return match state.queue_mode.load(Ordering::Relaxed) {
            0 => axum::Json(json!({"queue":40})).into_response(),
            1 => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            2 => ([("content-type", "application/json")], "invalid JSON").into_response(),
            3 => Body::from_stream(futures_util::stream::once(async { Ok::<_, std::io::Error>(Bytes::from_static(b"{\"queue\":40}")) })).into_response(),
            4 => axum::Json(json!({"queue":-1})).into_response(),
            5 => {
                tokio::time::sleep(Duration::from_millis(200)).await;
                axum::Json(json!({"queue":40})).into_response()
            }
            _ => axum::Json(json!({"queue":0})).into_response(),
        };
    }
    let method = request.method().clone();
    let headers = request.headers().clone();
    let body = to_bytes(request.into_body(), 128 * 1024 * 1024).await.unwrap_or_default();
    state.seen.lock().expect("seen lock").push(Seen { at: Instant::now(), path: path.clone(), headers: headers.clone(), body: body.clone() });
    if path.starts_with("/v1/files/") {
        return ([("content-type", "application/octet-stream")], "file bytes").into_response();
    }
    if path.split('?').next() == Some("/v1/files") && method == axum::http::Method::GET {
        return axum::Json(json!({"object":"list","data":[],"has_more":false})).into_response();
    }
    if path == "/v1/files" {
        let id = format!("file_{}_{}", state.id, state.counter.fetch_add(1, Ordering::Relaxed));
        return axum::Json(json!({"id":id,"object":"file"})).into_response();
    }
    let value: Value = serde_json::from_slice(&body).unwrap_or(json!({}));
    if let Some(ms) = value["delay_ms"].as_u64() {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }
    if value["mode"] == "error" {
        return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "3"), ("x-upstream", "yes")], "native error bytes").into_response();
    }
    if value["mode"] == "redirect" {
        return (StatusCode::TEMPORARY_REDIRECT, [("location", "http://127.0.0.1:1/leak")], "redirect").into_response();
    }
    if value["mode"] == "headers_late" {
        tokio::time::sleep(Duration::from_millis(1300)).await;
    }
    let response_id = format!("resp_{}_{}", state.id, state.counter.fetch_add(1, Ordering::Relaxed));
    if value["mode"] == "gzip" {
        return ([("content-encoding", "gzip")], "compressed garbage").into_response();
    }
    if value["stream"] == true {
        let hold = value["mode"] == "hold";
        let response = path.starts_with("/v1/responses");
        let payload = if response { format!("event: response.created\r\ndata: {{\"response\":{{\"id\":\"{response_id}\"}}}}\r\n\r\n") } else { "data: {\"text\":\"first\"}\n\n".to_string() };
        let events = value["events"].as_u64().unwrap_or(0);
        let output = async_stream::stream! {
            for c in payload.as_bytes().chunks(3) { yield Ok::<_, std::io::Error>(Bytes::copy_from_slice(c)); }
            if hold { std::future::pending::<()>().await; }
            for index in 0..events {
                yield Ok(Bytes::from(format!("data: {{\"index\":{index}}}\n\n")));
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
            yield Ok(Bytes::from_static(b"data: [DONE]\n\n"));
        };
        return ([("content-type", "text/event-stream")], Body::from_stream(output)).into_response();
    }
    if value["mode"] == "late_id" {
        return ([("content-type", "application/json")], format!("{{\"output\":\"{}\",\"id\":\"{response_id}\"}}", "x".repeat(8 * 1024 * 1024))).into_response();
    }
    if path.starts_with("/v1/responses") {
        return axum::Json(json!({"id":response_id,"object":"response","backend":state.id})).into_response();
    }
    axum::Json(json!({"backend":state.id,"ok":true})).into_response()
}
