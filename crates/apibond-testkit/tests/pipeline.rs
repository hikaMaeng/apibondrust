//! Hold back the client's final byte and observe the actual backend socket.
mod support;
use apibond_testkit::serve::{Server, serve};
use apibond_testkit::stack::Stack;
use axum::extract::{ConnectInfo, Request};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::{Extension, Router, routing::post};
use futures_util::StreamExt;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const CHAT: &str = "/v1/chat/completions";
const PART: usize = 32 * 1024;
const DONE: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\ndata: [DONE]\n\n";

#[derive(Default)]
struct Seen {
    starts: usize,
    first: usize,
    complete: Vec<Vec<u8>>,
    leaked: bool,
}

struct Pipeline {
    stack: Stack,
    lan: Server,
    _backend: Server,
    seen: Arc<Mutex<Seen>>,
}

impl Pipeline {
    async fn new() -> Self {
        Self::with(60_000, false).await
    }

    async fn with(idle_ms: u64, early_reply: bool) -> Self {
        let seen = Arc::new(Mutex::new(Seen::default()));
        let state = seen.clone();
        let app = Router::new().route(
            CHAT,
            post(move |request: Request| {
                let state = state.clone();
                async move {
                    {
                        let mut state = state.lock().unwrap();
                        state.starts += 1;
                        state.leaked |= request.headers().keys().any(|h| h.as_str().starts_with("x-apibond-"));
                    }
                    let mut frames = request.into_body().into_data_stream();
                    let mut bytes = Vec::new();
                    while let Some(frame) = frames.next().await {
                        let Ok(chunk) = frame else { return StatusCode::BAD_REQUEST.into_response() };
                        if bytes.is_empty() && !chunk.is_empty() {
                            state.lock().unwrap().first += 1;
                            if early_reply {
                                return ([("content-type", "text/event-stream")], DONE).into_response();
                            }
                        }
                        bytes.extend_from_slice(&chunk);
                    }
                    state.lock().unwrap().complete.push(bytes);
                    ([("content-type", "text/event-stream")], DONE).into_response()
                }
            }),
        );
        let backend = serve(app).await;
        let mut config = support::config(&backend.url, &backend.url);
        config.models.get_mut("bonded-model").unwrap().allow_raw = false;
        config.events.inline_body_bytes = PART;
        config.events.part_bytes = PART;
        config.events.part_memory_bytes = 64 * 1024 * 1024;
        config.events.series_keep_secs = 600;
        config.transport.json_body_idle_timeout_ms = Some(idle_ms);
        let stack = Stack::start(config, Default::default(), 1).await;
        // The test stack and backend both use real loopback sockets. Assign
        // a LAN peer to the second gateway listener only.
        let peer = ConnectInfo("192.168.0.111:41000".parse::<SocketAddr>().unwrap());
        let lan = serve(apibond_gateway::router(stack.gateway.clone()).layer(Extension(peer))).await;
        Self { stack, lan, _backend: backend, seen }
    }

    async fn start(&self, body: &str) -> TcpStream {
        let addr = self.lan.url.trim_start_matches("http://");
        let mut socket = TcpStream::connect(addr).await.unwrap();
        let headers = format!(
            "POST {CHAT} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nx-apibond-pipeline: true\r\nx-apibond-backend: server-a\r\nx-apibond-model: bonded-model\r\nx-session-id: fixed\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        socket.write_all(headers.as_bytes()).await.unwrap();
        let before = self.seen.lock().unwrap().first;
        let complete = self.seen.lock().unwrap().complete.len();
        socket.write_all(&body.as_bytes()[..PART]).await.unwrap();
        support::wait_for(|| self.seen.lock().unwrap().first == before + 1).await;
        socket.write_all(&body.as_bytes()[PART..body.len() - 1]).await.unwrap();
        assert_eq!(self.seen.lock().unwrap().complete.len(), complete);
        socket
    }

    async fn send(&self, body: &str) -> String {
        let mut socket = self.start(body).await;
        socket.write_all(&body.as_bytes()[body.len() - 1..]).await.unwrap();
        Self::read(socket).await
    }

    async fn read(mut socket: TcpStream) -> String {
        let mut response = String::new();
        tokio::time::timeout(Duration::from_secs(5), socket.read_to_string(&mut response)).await.unwrap().unwrap();
        response
    }

    async fn idle(&self) {
        self.stack.wait_idle().await;
        let gw = &self.stack.gateway;
        support::wait_for(|| self.stack.worker.relay.parts.reserved_bytes() == 0 && gw.pool.stats().active == 0 && gw.buffer.available_permits() == gw.config.limits.buffered_json_budget_bytes).await;
    }

    fn request(&self, url: &str, body: String) -> reqwest::RequestBuilder {
        self.stack
            .client
            .post(format!("{url}{CHAT}"))
            .header("x-apibond-pipeline", "true")
            .header("x-apibond-backend", "server-a")
            .header("x-apibond-model", "bonded-model")
            .header("x-session-id", "fixed")
            .header("content-type", "application/json")
            .body(body)
    }
}

fn prompt() -> String {
    let prefix = r#"{ "model" : "bonded-model", "messages":[{"role":"user","content":""#;
    // An escape sequence crosses the first part boundary. The escaped
    // quote and the close brace in the string must both remain opaque.
    format!(r#"{prefix}{}\"}}{}"}}],"stream":true"#, "a".repeat(PART - prefix.len() - 1), "b".repeat(2 * PART))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn first_part_reaches_backend_before_client_finishes_and_sse_reaches_done() {
    let p = Pipeline::new().await;
    let image = format!(
        r#"{{"model":"bonded-model","messages":[{{"role":"user","content":[{{"type":"image_url","image_url":{{"url":"data:image/png;base64,{}"}}}}]}}],"stream":true,"max_tokens":17}}"#,
        "A".repeat(3 * PART)
    );
    for body in [prompt() + "}", image] {
        let response = p.send(&body).await;
        assert!(response.starts_with("HTTP/1.1 200") && response.contains("data: [DONE]"), "{response}");
        p.idle().await;
        let seen = p.seen.lock().unwrap();
        assert!(!seen.leaked);
        assert_eq!(seen.complete.last().unwrap(), body.replace("bonded-model", "actual-model").as_bytes());
    }
    assert_eq!(p.seen.lock().unwrap().starts, 2);
    assert_eq!(p.stack.worker.relay.parts.stats().streaming_series, 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn premature_backend_success_cannot_commit_an_incomplete_upload() {
    let p = Pipeline::with(60_000, true).await;
    let mut socket = p.start(&(prompt() + "}")).await;
    support::wait_for(|| p.stack.worker.relay.parts.reserved_bytes() == 0).await;
    socket.write_all(b"}").await.unwrap();
    let response = Pipeline::read(socket).await;
    assert!(response.starts_with("HTTP/1.1 502") && !response.contains("data: [DONE]"), "{response}");
    p.idle().await;
    assert_eq!(p.seen.lock().unwrap().starts, 1);
    assert_eq!(p.stack.worker.relay.parts.stats().streaming_series, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn idle_client_releases_worker_before_the_orphan_timeout() {
    let p = Pipeline::with(1000, false).await;
    let socket = p.start(&(prompt() + "}")).await;
    let response = Pipeline::read(socket).await;
    assert!(response.starts_with("HTTP/1.1 408"), "{response}");
    p.idle().await;
    assert!(p.seen.lock().unwrap().complete.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn invalid_tails_and_disconnects_never_complete_and_retire_the_series() {
    let p = Pipeline::new().await;
    for tail in ["]", r#","mo\u0064el":"bonded-model"}"#, r#","store":true}"#, r#","previous_response_id":"x"}"#, r#","metadata":{"session_id":"changed"}}"#, r#","tools":[{"type":"function"}]}"#] {
        let response = p.send(&(prompt() + tail)).await;
        assert!(response.starts_with("HTTP/1.1 400"), "{response}");
        p.idle().await;
    }
    drop(p.start(&(prompt() + "}")).await);
    p.idle().await;
    assert!(p.seen.lock().unwrap().complete.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn trusted_peer_and_matching_first_field_are_required_before_call() {
    let p = Pipeline::new().await;
    let valid = prompt() + "}";
    let forged = p.request(&p.stack.proxy.url, valid.clone()).header("host", "192.168.0.10").header("x-forwarded-for", "192.168.0.12").send().await.unwrap();
    assert_eq!(forged.status(), 403);
    for req in [
        p.request(&p.lan.url, valid.replace("bonded-model", "other")),
        p.request(&p.lan.url, valid.clone()).header("x-apibond-raw", "true"),
        p.request(&p.lan.url, valid.clone()).header("x-apibond-pipeline", "true"),
        p.request(&p.lan.url, format!("{{\"model\":\"bonded-model\"}}{}", " ".repeat(PART * 3))),
    ] {
        let response = req.send().await.unwrap();
        assert_eq!(response.status(), 400);
    }
    p.idle().await;
    assert_eq!(p.seen.lock().unwrap().starts, 0);
}
