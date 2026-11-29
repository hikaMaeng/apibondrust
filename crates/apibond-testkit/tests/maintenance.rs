//! Health and queue probes and what they do to routing (ported from the
//! original `tests/proxy.rs`). The probe loop runs in the worker.

mod support;

use serde_json::json;
use std::sync::atomic::Ordering;
use support::{Fixture, wait_for};

/// Original `failed_reassignment_preserves_affinity_when_the_owner_recovers`.
/// The owner is down and the only other backend is full: the original
/// answered 503; now the call waits (concept §5) and, when the owner's
/// health comes back, runs there — the session never moved.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failed_reassignment_preserves_affinity_when_the_owner_recovers() {
    let f = Fixture::with(|c| {
        c.backends.get_mut("server-a").unwrap().health_path = Some("/health".into());
        for backend in c.backends.values_mut() {
            backend.capacity = 1;
        }
        c.transport.health_interval_ms = 10;
    })
    .await;
    let routing = f.stack.worker.routing.snapshot();
    wait_for(|| routing.backends[0].available()).await;
    for session in ["stable", "warm-a-1", "warm-a-2", "warm-a-3"] {
        let response = f.post("/v1/chat/completions", json!({"model":"bonded-model"})).header("x-session-id", session).header("x-apibond-backend", "server-a").send().await.unwrap();
        assert_eq!(response.status(), 200);
        response.bytes().await.unwrap();
    }
    let occupied =
        f.post("/v1/chat/completions", json!({"model":"bonded-model","stream":true,"mode":"hold"})).header("x-session-id", "occupied-b").header("x-apibond-backend", "server-b").send().await.unwrap();
    assert_eq!(occupied.status(), 200);
    let mappings = f.sessions().await.as_u64().unwrap();
    f.a.health_status.store(503, Ordering::Relaxed);
    wait_for(|| !routing.backends[0].available()).await;
    let waiting = tokio::spawn(f.post("/v1/chat/completions", json!({"model":"bonded-model"})).header("x-session-id", "stable").send());
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(!waiting.is_finished(), "owner down, other backend full: the call waits");
    assert_eq!(f.sessions().await, mappings);
    f.a.health_status.store(200, Ordering::Relaxed);
    wait_for(|| routing.backends[0].available()).await;
    let recovered = tokio::time::timeout(std::time::Duration::from_secs(3), waiting).await.expect("health recovery wakes the waiting call").unwrap().unwrap();
    assert_eq!(recovered.status(), 200);
    assert_eq!(recovered.headers()["x-apibond-backend"], "server-a");
    recovered.bytes().await.unwrap();
    drop(occupied);
    f.wait_idle().await;
    let continued = f.post("/v1/chat/completions", json!({"model":"bonded-model"})).header("x-session-id", "stable").send().await.unwrap();
    assert_eq!(continued.status(), 200);
    assert_eq!(continued.headers()["x-apibond-backend"], "server-a");
    continued.bytes().await.unwrap();
    assert_eq!(f.sessions().await, mappings);
}

/// Original `successful_reassignment_updates_affinity_and_session_counts`.
/// The one sessionless request now gets an issued session, so the final
/// count is one higher than the original's 2.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn successful_reassignment_updates_affinity_and_session_counts() {
    let f = Fixture::with(|c| {
        c.backends.get_mut("server-a").unwrap().health_path = Some("/health".into());
        c.transport.health_interval_ms = 10;
    })
    .await;
    let routing = f.stack.worker.routing.snapshot();
    wait_for(|| routing.backends[0].available()).await;
    let first = f.post("/v1/chat/completions", json!({"model":"bonded-model"})).header("x-session-id", "stable").header("x-apibond-backend", "server-a").send().await.unwrap();
    first.bytes().await.unwrap();
    f.a.health_status.store(503, Ordering::Relaxed);
    wait_for(|| !routing.backends[0].available()).await;
    let moved = f.post("/v1/chat/completions", json!({"model":"bonded-model"})).header("x-session-id", "stable").send().await.unwrap();
    assert_eq!(moved.status(), 200);
    assert_eq!(moved.headers()["x-apibond-backend"], "server-b");
    moved.bytes().await.unwrap();
    assert_eq!(f.sessions().await, 1);
    f.a.health_status.store(200, Ordering::Relaxed);
    wait_for(|| routing.backends[0].available()).await;
    let continued = f.post("/v1/chat/completions", json!({"model":"bonded-model"})).header("x-session-id", "stable").send().await.unwrap();
    assert_eq!(continued.headers()["x-apibond-backend"], "server-b");
    continued.bytes().await.unwrap();
    let cursor = f.post("/v1/chat/completions", json!({"model":"bonded-model"})).header("x-apibond-backend", "server-a").send().await.unwrap();
    let issued = cursor.headers()["x-apibond-session-id"].to_str().unwrap().to_owned();
    cursor.bytes().await.unwrap();
    // The original's sessionless request left no entry, so `fresh` went to
    // server-a (fewer sessions). Now the issued session is pinned to server-a:
    // one session each, the cursor (moved past server-a) decides.
    let again = f.post("/v1/chat/completions", json!({"model":"bonded-model"})).header("x-apibond-session-id", &issued).send().await.unwrap();
    assert_eq!(again.headers()["x-apibond-backend"], "server-a");
    again.bytes().await.unwrap();
    let fresh = f.post("/v1/chat/completions", json!({"model":"bonded-model"})).header("x-session-id", "fresh").send().await.unwrap();
    assert_eq!(fresh.headers()["x-apibond-backend"], "server-b");
    fresh.bytes().await.unwrap();
    assert_eq!(f.sessions().await, 3);
}

/// Original `maintenance_discards_failed_and_invalid_queue_samples`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn maintenance_discards_failed_and_invalid_queue_samples() {
    let f = Fixture::with(|c| {
        c.backends.get_mut("server-a").unwrap().queue_path = Some("/queue".into());
        c.transport.health_interval_ms = 10;
        c.transport.health_timeout_ms = 40;
    })
    .await;
    let routing = f.stack.worker.routing.snapshot();
    for mode in 1..=5 {
        f.a.queue_mode.store(0, Ordering::Relaxed);
        wait_for(|| routing.backends[0].queue.load(Ordering::Relaxed) == 40).await;
        f.a.queue_mode.store(mode, Ordering::Relaxed);
        wait_for(|| routing.backends[0].queue.load(Ordering::Relaxed) == 0).await;
        assert!(routing.backends[0].available());
        let mut selected = std::collections::HashSet::new();
        for request in 0..2 {
            let response = f.post("/v1/chat/completions", json!({"model":"bonded-model"})).header("x-session-id", format!("queue-{mode}-{request}")).send().await.unwrap();
            assert_eq!(response.status(), 200);
            selected.insert(response.headers()["x-apibond-backend"].to_str().unwrap().to_string());
            response.bytes().await.unwrap();
        }
        assert_eq!(selected.len(), 2, "invalid queue mode {mode}");
    }
    f.a.queue_mode.store(0, Ordering::Relaxed);
    wait_for(|| routing.backends[0].queue.load(Ordering::Relaxed) == 40).await;
    f.a.queue_mode.store(6, Ordering::Relaxed);
    wait_for(|| routing.backends[0].queue.load(Ordering::Relaxed) == 0).await;
}
