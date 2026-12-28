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
    listener: Server,
    _backend: Server,
    seen: Arc<Mutex<Seen>>,
}

enum Bindings {
    Single,
    Matched,
    Mixed,
}

impl Pipeline {
    async fn new() -> Self {
        Self::with(60_000, false).await
    }

    async fn with(idle_ms: u64, early_reply: bool) -> Self {
        Self::configured(idle_ms, early_reply, Bindings::Matched).await
    }

    async fn single() -> Self {
        Self::configured(60_000, false, Bindings::Single).await
    }

    async fn configured(idle_ms: u64, early_reply: bool, bindings: Bindings) -> Self {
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
                        state.leaked |= request.headers().keys().any(|h| h.as_str().starts_with("x-apibond-") || matches!(h.as_str(), "authorization" | "x-bond-token"));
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
        let model = config.models.get_mut("bonded-model").unwrap();
        model.allow_raw = false;
        if matches!(bindings, Bindings::Single) {
            model.backends.truncate(1);
        } else {
            model.backends[1].model = "alternate-model".into();
            if matches!(bindings, Bindings::Mixed) {
                model.backends[1].capabilities = Some(vec![]);
            }
        }
        config.events.inline_body_bytes = PART;
        config.events.part_bytes = PART;
        config.events.part_memory_bytes = 64 * 1024 * 1024;
        config.events.series_keep_secs = 600;
        config.transport.json_body_idle_timeout_ms = Some(idle_ms);
        let stack = Stack::start(config, Default::default(), 1).await;
        // The test stack and backend both use real loopback sockets. Assign
        // a LAN peer to the second gateway listener only.
        let peer = ConnectInfo("192.168.0.111:41000".parse::<SocketAddr>().unwrap());
        let listener = serve(apibond_gateway::router(stack.gateway.clone()).layer(Extension(peer))).await;
        Self { stack, listener, _backend: backend, seen }
    }

    async fn start(&self, body: &str) -> TcpStream {
        self.start_with(body, "x-apibond-pipeline: true\r\nx-apibond-backend: server-a\r\nx-apibond-model: bonded-model\r\nx-session-id: fixed\r\n", true).await
    }

    async fn start_with(&self, body: &str, extra: &str, expect_early: bool) -> TcpStream {
        let addr = self.listener.url.trim_start_matches("http://");
        let mut socket = TcpStream::connect(addr).await.unwrap();
        let headers = format!("POST {CHAT} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
        socket.write_all(headers.as_bytes()).await.unwrap();
        let (before, starts, complete) = {
            let seen = self.seen.lock().unwrap();
            (seen.first, seen.starts, seen.complete.len())
        };
        socket.write_all(&body.as_bytes()[..PART]).await.unwrap();
        if expect_early {
            support::wait_for(|| self.seen.lock().unwrap().first == before + 1).await;
        } else {
            support::wait_for(|| self.stack.worker.relay.parts.reserved_bytes() >= body.len()).await;
            assert_eq!(self.seen.lock().unwrap().starts, starts);
        }
        socket.write_all(&body.as_bytes()[PART..body.len() - 1]).await.unwrap();
        assert_eq!(self.seen.lock().unwrap().complete.len(), complete);
        socket
    }

    async fn send(&self, body: &str) -> String {
        let mut socket = self.start(body).await;
        socket.write_all(&body.as_bytes()[body.len() - 1..]).await.unwrap();
        Self::read(socket).await
    }

    async fn chat(&self, body: &str, extra: &str, expect_early: bool, issued: bool) -> String {
        let mut socket = self.start_with(body, extra, expect_early).await;
        socket.write_all(&body.as_bytes()[body.len() - 1..]).await.unwrap();
        let response = Self::read(socket).await;
        let (headers, events) = response.split_once("\r\n\r\n").unwrap();
        assert!(headers.starts_with("HTTP/1.1 200") && events.contains("data: [DONE]"), "{response}");
        let headers = headers.to_ascii_lowercase();
        let value = |name: &str| headers.lines().find_map(|s| s.strip_prefix(name)).map(str::trim);
        let session = value("x-apibond-session-id:");
        if issued {
            assert!(session.is_some_and(|id| id.starts_with("apibond-")), "{headers}");
        } else {
            assert!(session.is_none(), "{headers}");
        }
        let backend = value("x-apibond-backend:").unwrap();
        let model = match backend {
            "server-a" => "actual-model",
            "server-b" => "alternate-model",
            other => panic!("unexpected backend {other}"),
        };
        self.idle().await;
        assert_eq!(self.stack.worker.routing.snapshot().status()["models"]["bonded-model"], 1);
        let seen = self.seen.lock().unwrap();
        assert!(!seen.leaked);
        assert_eq!(seen.complete.len(), 1);
        assert_eq!(seen.complete[0], body.replace("bonded-model", model).as_bytes());
        backend.into()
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
async fn standard_chat_issues_a_session_and_streams_to_a_single_backend_or_matched_pool() {
    for p in [Pipeline::single().await, Pipeline::new().await] {
        let backend = p.chat(&(prompt() + "}"), "", true, true).await;
        if p.stack.gateway.config.models["bonded-model"].backends.len() == 1 {
            assert_eq!(backend, "server-a");
        }
        assert_eq!(p.stack.worker.relay.parts.stats().streaming_series, 1);
        assert_eq!(p.seen.lock().unwrap().starts, 1);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn client_tools_and_structured_output_on_a_compatible_pool_use_one_upload() {
    let p = Pipeline::new().await;
    let body = prompt() + r#","tools":[{"type":"function","function":{"name":"read"}}],"response_format":{"type":"json_schema"},"max_tokens":17}"#;
    p.chat(&body, "", true, true).await;
    assert_eq!(p.stack.worker.relay.parts.stats().streaming_series, 1);
    assert_eq!(p.seen.lock().unwrap().starts, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn just_the_backend_header_resolves_a_mixed_pool_for_early_upload() {
    let p = Pipeline::configured(60_000, false, Bindings::Mixed).await;
    assert_eq!(p.chat(&(prompt() + "}"), "x-apibond-backend: server-b\r\n", true, true).await, "server-b");
    assert_eq!(p.stack.worker.relay.parts.stats().streaming_series, 1);
    assert_eq!(p.seen.lock().unwrap().starts, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn early_routing_accepts_stream_first_and_ignores_a_nested_model() {
    let p = Pipeline::single().await;
    let body = format!(r#"{{"stream":true,"options":{{"model":"nested"}},"model":"bonded-model","messages":[{{"role":"user","content":"{}"}}]}}"#, "a".repeat(3 * PART));
    p.chat(&body, "", true, true).await;
    assert_eq!(p.stack.worker.relay.parts.stats().streaming_series, 1);
    assert_eq!(p.seen.lock().unwrap().starts, 1);

    let p = Pipeline::single().await;
    let nested_only = body.replace(r#""model":"bonded-model","#, "").replace("nested", "bonded-model");
    let mut socket = p.start_with(&nested_only, "", false).await;
    socket.write_all(b"}").await.unwrap();
    let response = Pipeline::read(socket).await;
    assert!(response.starts_with("HTTP/1.1 400"), "{response}");
    p.idle().await;
    assert_eq!(p.seen.lock().unwrap().starts, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn opt_out_and_mixed_capabilities_keep_validation_before_call() {
    for (p, extra) in [(Pipeline::single().await, "x-apibond-pipeline: false\r\n"), (Pipeline::configured(60_000, false, Bindings::Mixed).await, "")] {
        p.chat(&(prompt() + "}"), extra, false, true).await;
        assert_eq!(p.stack.worker.relay.parts.stats().streaming_series, 0);
        assert_eq!(p.seen.lock().unwrap().starts, 1);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn automatic_upload_preserves_late_session_and_long_trailing_whitespace() {
    let p = Pipeline::single().await;
    let late = prompt() + r#","metadata":{"session_id":"late-session"}}"#;
    p.chat(&late, "", true, false).await;
    let p = Pipeline::single().await;
    let padded = prompt() + "}" + &" ".repeat(2 * PART);
    p.chat(&padded, "", true, true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn automatic_upload_cancels_duplicate_models_and_disconnects_without_committing_a_session() {
    let p = Pipeline::single().await;
    let duplicate = prompt() + r#","mo\u0064el":"bonded-model"}"#;
    let mut socket = p.start_with(&duplicate, "", true).await;
    socket.write_all(b"}").await.unwrap();
    let response = Pipeline::read(socket).await;
    assert!(response.starts_with("HTTP/1.1 400"), "{response}");
    p.idle().await;
    drop(p.start_with(&(prompt() + "}"), "", true).await);
    p.idle().await;
    assert_eq!(p.stack.worker.routing.snapshot().status()["models"]["bonded-model"], 0);
    assert!(p.seen.lock().unwrap().complete.is_empty());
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
        p.request(&p.listener.url, valid.replace("bonded-model", "other")),
        p.request(&p.listener.url, valid.clone()).header("x-apibond-raw", "true"),
        p.request(&p.listener.url, valid.clone()).header("x-apibond-pipeline", "true"),
        p.request(&p.listener.url, format!("{{\"model\":\"bonded-model\"}}{}", " ".repeat(PART * 3))),
    ] {
        let response = req.send().await.unwrap();
        assert_eq!(response.status(), 400);
    }
    p.idle().await;
    assert_eq!(p.seen.lock().unwrap().starts, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn domain_upload_checks_the_token_and_model_before_sending_the_first_part() {
    use apibond_config::AdminConfig;
    use apibond_gateway::Gateway;
    use serde_json::{Value, json};

    const ADMIN: &str = "pipeline-test-admin";
    for restricted in [false, true] {
        let mut p = Pipeline::single().await;
        let stack = &mut p.stack;
        let mut config = stack.gateway.config.clone();
        config.models.insert("blocked".into(), config.models["bonded-model"].clone());
        let dir = apibond_testkit::stack::scratch("pipeline-token");
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("apibond.json");
        stack.env.insert("APIBOND_ADMIN_TOKEN".into(), ADMIN.into());
        let gw = Gateway::start_with_config_path(config, &stack.env, stack.local.clone(), &stack.servers, "", &path).unwrap();
        let admin = AdminConfig::from_env(path, &stack.env).unwrap();
        let control = serve(apibond_gateway::router_with_admin(gw.clone(), admin)).await;
        p.listener = serve(apibond_gateway::ingress::router(gw.clone(), "127.0.0.1".parse().unwrap())).await;
        stack.gateway = gw;
        support::wait_for(|| stack.gateway.observing() == 1).await;

        let change = async |body: Value| {
            let req = stack.client.post(format!("{}/admin/tokens", control.url)).bearer_auth(ADMIN).header("content-type", "application/json");
            let response = req.body(body.to_string()).send().await.unwrap().error_for_status().unwrap();
            serde_json::from_str::<Value>(&response.text().await.unwrap()).unwrap()
        };
        let issued = change(json!({"action":"issue"})).await;
        let key = issued["issued"]["secret"].as_str().unwrap();
        let mut headers = format!("Authorization: Bearer {key}\r\n");
        let body = prompt() + "}";
        let request = |data: String| stack.client.post(format!("{}{CHAT}", p.listener.url)).header("x-apibond-domain", "1").header("content-type", "application/json").body(data);
        assert_eq!(request(body.clone()).send().await.unwrap().status(), 401);
        assert_eq!(request(body.clone()).bearer_auth("invalid").send().await.unwrap().status(), 401);
        if restricted {
            change(json!({"action":"update","revision":issued["settings"]["revision"],"id":issued["issued"]["id"],"header":"x-bond-token","disabled_models":["blocked"]})).await;
            headers = format!("x-bond-token: {key}\r\n");
            let denied = request(body.replace("bonded-model", "blocked")).header("x-bond-token", key).send().await.unwrap();
            assert_eq!(denied.status(), 403);
        }
        assert_eq!(stack.worker.relay.parts.stats().memory_series, 0);
        assert_eq!(p.seen.lock().unwrap().starts, 0);
        p.chat(&body, &format!("x-apibond-domain: 1\r\n{headers}"), true, true).await;
        assert_eq!(p.stack.worker.relay.parts.stats().streaming_series, 1);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
