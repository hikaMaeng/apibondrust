//! Failure statuses and admission limits (ported from the original
//! `tests/proxy.rs`): a failure is a result event carrying the status, and
//! the gateway answers with the original status and envelope.

mod support;

use axum::body::Bytes;
use serde_json::json;
use std::sync::atomic::Ordering;
use std::time::Duration;
use support::Fixture;

/// Original `session_connect_failure_does_not_replay_and_next_stateless_request_can_move`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn session_connect_failure_does_not_replay_and_next_stateless_request_can_move() {
    let f = Fixture::new().await;
    let response = f.post("/v1/chat/completions", json!({"model":"bonded-model"})).header("x-session-id", "s").header("x-apibond-backend", "server-a").send().await.unwrap();
    response.bytes().await.unwrap();
    f._a.task.abort();
    tokio::time::sleep(Duration::from_millis(10)).await;
    let response = f.post("/v1/chat/completions", json!({"model":"bonded-model"})).header("x-session-id", "s").send().await.unwrap();
    assert_eq!(response.status(), 502);
    let envelope: serde_json::Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(envelope["error"]["code"], 502);
    assert!(f.b.seen.lock().unwrap().is_empty());
    let response = f.post("/v1/chat/completions", json!({"model":"bonded-model"})).header("x-session-id", "s").send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["x-apibond-backend"], "server-b");
    response.bytes().await.unwrap();
}

/// A configured header timeout answers 504 with the Anthropic envelope on
/// the Messages API.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_configured_header_timeout_answers_504() {
    let f = Fixture::with(|c| c.transport.header_timeout_ms = Some(200)).await;
    let response = f.post("/v1/messages", json!({"model":"bonded-model","mode":"headers_late"})).send().await.unwrap();
    assert_eq!(response.status(), 504);
    let envelope: serde_json::Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(envelope["type"], "error");
    f.wait_idle().await;
}

/// Original `body_limits_and_duplicate_keys_and_type_errors`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn body_limits_and_duplicate_keys_and_type_errors() {
    let f = Fixture::with(|c| {
        c.limits.max_json_bytes = 1024;
        c.limits.buffered_json_budget_bytes = 4096;
    })
    .await;
    for (body, status, encoding) in [
        (r#"{"model":"bonded-model","model":"other"}"#.to_string(), 400, None),
        ("{".to_string(), 400, None),
        (format!("{{\"model\":\"bonded-model\",\"data\":\"{}\"}}", "A".repeat(2048)), 413, None),
        ("{}".to_string(), 415, Some("gzip")),
    ] {
        let mut req = f.client().post(format!("{}/v1/chat/completions", f.url())).header("content-type", "application/json").body(body);
        if let Some(e) = encoding {
            req = req.header("content-encoding", e);
        }
        assert_eq!(req.send().await.unwrap().status().as_u16(), status);
    }
    assert!(f.seen().is_empty());
    let chunks = futures_util::stream::iter(vec![Ok::<_, std::io::Error>(Bytes::from(format!("{{\"model\":\"bonded-model\",\"data\":\"{}\"}}", "A".repeat(2048))))]);
    let res = f.client().post(format!("{}/v1/chat/completions", f.url())).header("content-type", "application/json").body(reqwest::Body::wrap_stream(chunks)).send().await.unwrap();
    assert_eq!(res.status(), 413);
}

/// Original `chunked_memory_admission_never_waits_with_partial_reservations`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chunked_memory_admission_never_waits_with_partial_reservations() {
    let f = Fixture::with(|c| {
        c.limits.max_json_bytes = 1024;
        c.limits.buffered_json_budget_bytes = 2048;
    })
    .await;
    let stalled = async_stream::stream! {
        yield Ok::<_, std::io::Error>(Bytes::from_static(b"{\"model\":"));
        std::future::pending::<()>().await;
    };
    let req = f.client().post(format!("{}/v1/chat/completions", f.url())).header("content-type", "application/json").body(reqwest::Body::wrap_stream(stalled));
    let task = tokio::spawn(async move { req.send().await });
    let buffer = f.stack.gateway.buffer.clone();
    tokio::time::timeout(Duration::from_secs(2), async {
        while buffer.available_permits() != 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let response = f.post("/v1/chat/completions", json!({"model":"bonded-model"})).send().await.unwrap();
    assert_eq!(response.status(), 503);
    task.abort();
    f.wait_idle().await;
    tokio::time::timeout(Duration::from_secs(2), async {
        while buffer.available_permits() != 2048 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

/// Original `review_small_chunked_requests_release_upload_budget_before_inference_finishes`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn review_small_chunked_requests_release_upload_budget_before_inference_finishes() {
    let f = Fixture::with(|c| {
        c.limits.max_json_bytes = 1024;
        c.limits.buffered_json_budget_bytes = 4096;
    })
    .await;
    let mut tasks = Vec::new();
    for _ in 0..3 {
        let input = futures_util::stream::iter(vec![Ok::<_, std::io::Error>(Bytes::from_static(br#"{"model":"bonded-model","mode":"headers_late"}"#))]);
        let req = f.client().post(format!("{}/v1/chat/completions", f.url())).header("content-type", "application/json").body(reqwest::Body::wrap_stream(input));
        tasks.push(tokio::spawn(async move {
            let r = req.send().await.unwrap();
            let status = r.status();
            r.bytes().await.unwrap();
            status
        }));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(f.stack.gateway.buffer.available_permits(), 4096, "uploaded JSON still owns admission bytes during inference");
    }
    for task in tasks {
        assert_eq!(task.await.unwrap(), 200);
    }
    f.wait_idle().await;
}

/// The global request limit still answers 503 at the gateway, before any event.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_global_request_limit_answers_503_before_any_event() {
    let f = Fixture::with(|c| c.limits.max_open_requests = 1).await;
    let held = f.post("/v1/chat/completions", json!({"model":"bonded-model","mode":"headers_late"})).send();
    let held = tokio::spawn(held);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let rejected = f.post("/v1/chat/completions", json!({"model":"bonded-model"})).send().await.unwrap();
    assert_eq!(rejected.status(), 503);
    assert_eq!(held.await.unwrap().unwrap().status(), 200);
    assert_eq!(f.stack.worker.routing.snapshot().backends.iter().map(|b| b.active.load(Ordering::Relaxed)).sum::<usize>(), 0);
}
