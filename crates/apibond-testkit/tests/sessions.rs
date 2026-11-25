//! Session affinity, decided by the worker when it starts each call
//! (ported from the original `tests/proxy.rs`), and session-id issuance.

mod support;

use futures_util::{StreamExt, future::join_all};
use serde_json::json;
use support::Fixture;

/// Original `concurrent_first_session_is_atomic_and_new_sessions_balance`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_first_session_is_atomic_and_new_sessions_balance() {
    let f = Fixture::new().await;
    let calls = (0..40).map(|_| f.post("/v1/chat/completions", json!({"model":"bonded-model"})).header("x-session-id", "same").send());
    let replies = join_all(calls).await;
    let mut owner = None;
    for response in replies {
        let response = response.unwrap();
        assert_eq!(response.status(), 200);
        let id = response.headers()["x-apibond-backend"].to_str().unwrap().to_string();
        assert!(owner.as_ref().is_none_or(|o| o == &id));
        owner = Some(id);
        response.bytes().await.unwrap();
    }
    let f = Fixture::new().await;
    for i in 0..10 {
        f.post("/v1/chat/completions", json!({"model":"bonded-model"})).header("x-session-id", format!("s{i}")).send().await.unwrap().bytes().await.unwrap();
    }
    assert_eq!(f.a.calls(), 5);
    assert_eq!(f.b.calls(), 5);
    f.wait_idle().await;
}

/// Original `claude_agents_balance_and_keep_their_own_affinity`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn claude_agents_balance_and_keep_their_own_affinity() {
    let f = Fixture::new().await;
    let mut owners = Vec::new();
    for root in ["root-one", "root-two"] {
        for agent in ["main", "worker-a", "worker-b", "worker-c"] {
            let mut owner = None;
            for _ in 0..2 {
                let response = f
                    .post("/v1/messages", json!({"model":"bonded-model"}))
                    .header("x-claude-code-session-id", root)
                    .header("x-claude-code-agent-id", agent)
                    .header("x-claude-code-parent-agent-id", "main")
                    .send()
                    .await
                    .unwrap();
                assert_eq!(response.status(), 200);
                let backend = response.headers()["x-apibond-backend"].to_str().unwrap().to_owned();
                assert!(owner.as_ref().is_none_or(|o| o == &backend));
                owner = Some(backend);
                response.bytes().await.unwrap();
            }
            owners.push(owner.unwrap());
        }
    }
    assert_eq!(owners.iter().filter(|o| *o == "server-a").count(), 4);
    assert_eq!(owners.iter().filter(|o| *o == "server-b").count(), 4);
    assert_eq!(f.sessions().await, 8);
    let mut owner = None;
    for agent in ["main", "worker-a"] {
        let response = f
            .post("/v1/messages", json!({"model":"bonded-model"}))
            .header("x-apibond-session-id", "explicit")
            .header("x-claude-code-session-id", "root-one")
            .header("x-claude-code-agent-id", agent)
            .send()
            .await
            .unwrap();
        let backend = response.headers()["x-apibond-backend"].to_str().unwrap().to_owned();
        assert!(owner.as_ref().is_none_or(|o| o == &backend));
        owner = Some(backend);
        response.bytes().await.unwrap();
    }
    f.wait_idle().await;
}

/// Original `concurrent_claude_agents_use_both_backends_without_moving_an_agent`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_claude_agents_use_both_backends_without_moving_an_agent() {
    let f = Fixture::with(|c| {
        for b in c.backends.values_mut() {
            b.capacity = 4;
        }
    })
    .await;
    let replies = join_all((0..8).map(|i| {
        f.post("/v1/messages", json!({"model":"bonded-model","stream":true})).header("x-claude-code-session-id", "shared-root").header("x-claude-code-agent-id", format!("agent-{i}")).send()
    }))
    .await;
    let mut owners = Vec::new();
    let mut streams = Vec::new();
    for response in replies {
        let response = response.unwrap();
        assert_eq!(response.status(), 200);
        owners.push(response.headers()["x-apibond-backend"].to_str().unwrap().to_owned());
        streams.push(response.bytes_stream());
    }
    assert_eq!(owners.iter().filter(|o| *o == "server-a").count(), 4);
    assert_eq!(owners.iter().filter(|o| *o == "server-b").count(), 4);
    for stream in &mut streams {
        while stream.next().await.is_some() {}
    }
    f.wait_idle().await;
    for (i, owner) in owners.iter().enumerate() {
        let response =
            f.post("/v1/messages", json!({"model":"bonded-model"})).header("x-claude-code-session-id", "shared-root").header("x-claude-code-agent-id", format!("agent-{i}")).send().await.unwrap();
        assert_eq!(response.headers()["x-apibond-backend"], owner.as_str());
        response.bytes().await.unwrap();
    }
    f.wait_idle().await;
}

/// The user's concept: a first request without a session id gets one from
/// the gateway, in the event payload and back in `x-apibond-session-id`;
/// sending it again keeps the backend. A request that names its own session
/// gets no new id.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_request_without_a_session_gets_one_and_keeps_its_backend_with_it() {
    let f = Fixture::new().await;
    let first = f.post("/v1/chat/completions", json!({"model":"bonded-model"})).send().await.unwrap();
    assert_eq!(first.status(), 200);
    let issued = first.headers()["x-apibond-session-id"].to_str().unwrap().to_owned();
    let backend = first.headers()["x-apibond-backend"].to_str().unwrap().to_owned();
    first.bytes().await.unwrap();
    assert!(issued.starts_with("apibond-"));
    for _ in 0..6 {
        let next = f.post("/v1/chat/completions", json!({"model":"bonded-model"})).header("x-apibond-session-id", &issued).send().await.unwrap();
        assert_eq!(next.headers()["x-apibond-backend"], backend.as_str());
        assert!(!next.headers().contains_key("x-apibond-session-id") || next.headers()["x-apibond-session-id"] == issued.as_str());
        next.bytes().await.unwrap();
    }
    let named = f.post("/v1/chat/completions", json!({"model":"bonded-model"})).header("x-session-id", "mine").send().await.unwrap();
    assert!(!named.headers().contains_key("x-apibond-session-id"));
    named.bytes().await.unwrap();
}
