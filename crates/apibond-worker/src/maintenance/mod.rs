//! Bounded periodic backend health and queue probes.

use crate::routing::{Backend, Routing, RoutingTable};
use axum::http::HeaderMap;
use futures_util::{StreamExt, stream};
use reqwest::{Method, Response, StatusCode, Url};
use serde_json::Value;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tokio::task::JoinHandle;

const CONCURRENT_PROBES: usize = 8;

pub fn spawn(table: &Arc<RoutingTable>, client: reqwest::Client) -> JoinHandle<()> {
    let weak = Arc::downgrade(table);
    let mut changes = table.changes();
    tokio::spawn(async move {
        loop {
            let Some(table) = weak.upgrade() else { break };
            let routing = table.snapshot();
            drop(table);
            tokio::select! {
                result = changes.changed() => if result.is_err() { break },
                () = async {
                    probe_all(&routing, &client).await;
                    if routing.backends.iter().any(|b| b.config.health_path.is_some() || b.config.queue_path.is_some()) {
                        routing.sweep();
                    }
                    tokio::time::sleep(Duration::from_millis(routing.config.transport.health_interval_ms)).await;
                } => {}
            }
        }
    })
}

async fn probe_all(routing: &Routing, client: &reqwest::Client) {
    let timeout = Duration::from_millis(routing.config.transport.health_timeout_ms);
    stream::iter(routing.backends.iter().cloned()).map(|backend| probe_backend(backend, client, timeout)).buffer_unordered(CONCURRENT_PROBES).for_each(|()| async {}).await;
}

async fn probe_backend(backend: Arc<Backend>, client: &reqwest::Client, timeout: Duration) {
    let started = Instant::now();
    let path = backend.config.health_path.as_deref();
    let response = probe(&backend, client, path, timeout).await;
    let ready = response.is_some_and(|res| {
        let status = res.status();
        if path.is_some() {
            status.is_success()
        } else {
            // A backend need not expose the models endpoint or implement HEAD.
            !status.is_server_error() || status == StatusCode::NOT_IMPLEMENTED
        }
    });
    backend.record_probe(ready, started);
    if let Some(path) = backend.config.queue_path.as_deref() {
        let response = probe(&backend, client, Some(path), timeout).await;
        let mut queue = 0;
        if let Some(res) = response
            && res.status().is_success()
            && res.content_length().is_some_and(|n| n <= 16384)
            && let Ok(bytes) = res.bytes().await
            && let Ok(v) = serde_json::from_slice::<Value>(&bytes)
            && let Some(n) = v.get("queue").and_then(Value::as_u64)
        {
            queue = n.min(usize::MAX as u64 / 4) as usize;
        }
        backend.queue.store(queue, Ordering::Relaxed);
    }
}

async fn probe(backend: &Backend, client: &reqwest::Client, path: Option<&str>, timeout: Duration) -> Option<Response> {
    let (method, url) = if let Some(path) = path {
        let mut url = Url::parse(&backend.config.base_url).ok()?;
        url.set_path(path);
        (Method::GET, url)
    } else {
        (Method::HEAD, Url::parse(&backend.url("/v1/models")).ok()?)
    };
    let mut headers = HeaderMap::new();
    backend.auth_headers(backend.config.apis[0], &mut headers);
    client.request(method, url).headers(headers).timeout(timeout).send().await.ok()
}
