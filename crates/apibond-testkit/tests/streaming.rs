//! Streaming: fragments in order before the result, capacity held for the
//! whole stream, and a client disconnect cancelling the relay.

mod support;

use futures_util::StreamExt;
use serde_json::json;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use support::{Fixture, wait_for};

/// Original `streaming_holds_capacity_and_cancels`, with the change the
/// event model brings (concept §5): a second call for the full pinned
/// backend is not refused with 503; it waits for capacity and runs as soon
/// as the first client disconnects — which cancels the first relay.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn streaming_holds_capacity_and_cancels() {
    let f = Fixture::with(|c| {
        c.backends.get_mut("server-a").unwrap().capacity = 1;
        c.backends.get_mut("server-b").unwrap().capacity = 1;
    })
    .await;
    let start = Instant::now();
    let response = f.post("/v1/chat/completions", json!({"model":"bonded-model","stream":true,"mode":"hold"})).header("x-session-id", "s").send().await.unwrap();
    let backend = response.headers()["x-apibond-backend"].to_str().unwrap().to_string();
    let mut body = response.bytes_stream();
    assert!(body.next().await.unwrap().unwrap().starts_with(b"dat"));
    assert!(start.elapsed() < Duration::from_millis(250));
    let held = f.stack.worker.routing.snapshot().backends.iter().find(|b| b.id == backend).unwrap().clone();
    assert_eq!(held.active.load(Ordering::Relaxed), 1);
    let waiting = {
        let request = f.post("/v1/chat/completions", json!({"model":"bonded-model"})).header("x-session-id", "s");
        tokio::spawn(async move { request.send().await.unwrap() })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!waiting.is_finished(), "the session's backend is full: the call waits, it is not refused");
    drop(body);
    let second = tokio::time::timeout(Duration::from_secs(5), waiting).await.expect("the cancel frees the backend").unwrap();
    assert_eq!(second.status(), 200);
    assert_eq!(second.headers()["x-apibond-backend"], backend.as_str());
    second.bytes().await.unwrap();
    f.wait_idle().await;
}

/// Many SSE events arrive complete and in order (each upstream chunk is a
/// fragment; fragments and the result share one connection).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stream_fragments_arrive_in_order() {
    let f = Fixture::new().await;
    let response = f.post("/v1/chat/completions", json!({"model":"bonded-model","stream":true,"events":300})).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    assert_eq!(response.headers()["x-accel-buffering"], "no");
    let text = response.text().await.unwrap();
    let indices: Vec<u64> = text.lines().filter_map(|l| l.strip_prefix("data: {\"index\":")).map(|rest| rest.trim_end_matches('}').parse().unwrap()).collect();
    assert_eq!(indices, (0..300).collect::<Vec<_>>());
    assert!(text.starts_with("data: {\"text\":\"first\"}\n\n"));
    assert!(text.ends_with("data: [DONE]\n\n"));
    f.wait_idle().await;
}

/// A client that leaves mid-stream gives the backend back at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_client_disconnect_cancels_the_relay() {
    let f = Fixture::new().await;
    let response = f.post("/v1/chat/completions", json!({"model":"bonded-model","stream":true,"mode":"hold"})).send().await.unwrap();
    let mut body = response.bytes_stream();
    body.next().await.unwrap().unwrap();
    let busy = || f.stack.worker.routing.snapshot().backends.iter().map(|b| b.active.load(Ordering::Relaxed)).sum::<usize>();
    assert_eq!(busy(), 1);
    drop(body);
    wait_for(|| busy() == 0).await;
    f.wait_idle().await;
}
