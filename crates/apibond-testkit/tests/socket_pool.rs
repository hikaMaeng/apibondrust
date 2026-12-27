mod support;
use apibond_config::Events;
use apibond_pool::Pool;
use ruvent::{Engine, EngineConfig};
use ruvent_client::link::Tcp;
use ruvent_client::producer::{Producer, ProducerConfig};
use ruvent_client::servers::Servers;
use ruvent_server::{Credentials, ServerOptions, serve};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use support::{Fixture, wait_for};
use tokio::net::TcpListener;
use tokio::time::timeout;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tcp_pools_share_server_budget_and_reserve() {
    let engine = Engine::start(EngineConfig::default()).await;
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let name = socket.local_addr().unwrap().to_string();
    let opts = ServerOptions { max_connections: 4, reserved_connections: 1, ..Default::default() };
    let credentials = Arc::new(Credentials::new([(String::new(), "test".into())]));
    let (stop, wait) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(serve(socket, engine, credentials, opts, async move {
        let _ = wait.await;
    }));
    let tcp = Arc::new(Tcp::new("test"));
    let servers = Servers::new([&name]);
    let events = Events { pool_max_lanes: 1, ..Default::default() };
    let gateway = Pool::gateway(tcp.clone(), &servers, String::new(), &events);
    wait_for(|| gateway.stats().ready == 1).await;
    let worker = Pool::replies(tcp.clone(), &name, String::new(), &events);
    wait_for(|| worker.stats().ready == 1).await;
    let extra = Pool::replies(tcp.clone(), &name, String::new(), &events);
    assert!(extra.acquire().await.is_none());
    wait_for(|| extra.stats().refused > 0).await;
    assert_eq!(extra.stats().lanes, 0);
    let base = Producer::start(tcp, &servers, ProducerConfig::default());
    assert!(timeout(Duration::from_secs(3), base.ready()).await.unwrap());
    let first = worker.acquire().await.unwrap();
    let second = worker.acquire().await.unwrap();
    assert_eq!(worker.stats().shared, 1);
    assert_eq!(worker.stats().active, 2);
    // Base connections also count toward the three occupied places at
    // which the server stops accepting optional connections.
    drop((first, second, worker, base));
    tokio::time::sleep(Duration::from_millis(2100)).await;
    let reclaimed = extra.acquire().await;
    wait_for(|| extra.stats().ready == 1).await;
    assert!(reclaimed.is_some() || extra.acquire().await.is_some());
    drop((gateway, extra, reclaimed));
    stop.send(()).unwrap();
    timeout(Duration::from_secs(10), server).await.unwrap().unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn held_streams_grow_reuse_share_then_release_lines() {
    let f = Fixture::with(|c| {
        c.events.pool_max_lanes = 7;
        c.events.pool_idle_secs = 1;
    })
    .await;
    let gw = &f.stack.gateway.pool;
    wait_for(|| gw.stats().ready == 3).await;
    let mut held = Vec::new();
    for i in 0..9 {
        let r = f.post("/v1/chat/completions", json!({"model":"bonded-model","stream":true,"mode":"hold"})).header("x-session-id", format!("hold{i}")).send().await.unwrap();
        assert_eq!(r.status(), 200);
        held.push(r);
    }
    assert_eq!(gw.stats().active, 9);
    assert_eq!(gw.stats().ready, 7);
    assert!(gw.stats().shared >= 2);
    let worker = f.stack.status().await;
    let stats = &worker["events"]["reply_pools"]["s0"];
    assert_eq!(stats["active"], 9);
    assert_eq!(stats["ready"], 7);
    assert!(stats["shared"].as_u64().unwrap() >= 2);
    let opened = gw.stats().opened;
    drop(held);
    wait_for(|| gw.stats().active == 0).await;
    f.wait_idle().await;
    let response = f.post("/v1/chat/completions", json!({"model":"bonded-model","stream":true,"events":8})).send().await.unwrap();
    assert!(response.text().await.unwrap().ends_with("data: [DONE]\n\n"));
    assert_eq!(gw.stats().opened, opened);
    wait_for(|| gw.stats().lanes == 0).await;
    assert_eq!(f.stack.gateway.observing(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn zero_expansion_preserves_base_path() {
    let f = Fixture::with(|c| c.events.pool_max_lanes = 0).await;
    let body = f.post("/v1/chat/completions", json!({"model":"bonded-model","stream":true,"events":5})).send().await.unwrap().text().await.unwrap();
    assert!(body.ends_with("data: [DONE]\n\n"));
    assert_eq!(f.stack.gateway.pool.stats().opened, 0);
    assert_eq!(f.stack.status().await["events"]["reply_pools"]["s0"]["fallback"], 1);
}
