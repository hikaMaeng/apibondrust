//! Two independent event servers: the gateway and the worker are connected
//! to both; calls spread over them and every answer comes back.

mod support;

use futures_util::future::join_all;
use serde_json::json;
use std::collections::HashMap;
use support::Fixture;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn calls_spread_over_two_event_servers_and_all_are_answered() {
    let f = Fixture::build(|_| {}, HashMap::new(), 2).await;
    let replies = join_all((0..200).map(|i| f.post("/v1/chat/completions", json!({"model":"bonded-model","n":i})).header("x-session-id", format!("s{}", i % 10)).send())).await;
    for reply in replies {
        let reply = reply.unwrap();
        assert_eq!(reply.status(), 200);
        reply.bytes().await.unwrap();
    }
    assert_eq!(f.a.calls() + f.b.calls(), 200, "every call relayed exactly once");
    let status = f.stack.status().await;
    let per_server = status["events"]["calls_per_server"].as_object().unwrap().clone();
    assert_eq!(per_server.len(), 2, "both event servers carried calls: {per_server:?}");
    assert!(per_server.values().all(|n| n.as_u64().unwrap() > 0));
    f.wait_idle().await;
}
