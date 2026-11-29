//! Backend health and queue probes (the original maintenance loop).
//!
//! Only a backend configured with `health_path` or `queue_path` is probed,
//! and the loop runs only when one is: probing a remote server's health has
//! no event to wait for, so this is the one periodic timer of the worker
//! (declared here, `transport.health_interval_ms`). Without probes there is
//! no timer at all: idle sessions and owners are dropped lazily on use and
//! by the LRU bounds ([`Routing::sweep`] also runs here when the loop exists).

use crate::routing::{Routing, RoutingTable};
use axum::http::HeaderMap;
use serde_json::Value;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::task::JoinHandle;

/// Waits for a configuration change when none of the backends have probes.
pub fn spawn(table: &Arc<RoutingTable>, client: reqwest::Client) -> JoinHandle<()> {
    let weak = Arc::downgrade(table);
    let mut changes = table.changes();
    tokio::spawn(async move {
        loop {
            let Some(table) = weak.upgrade() else { break };
            let routing = table.snapshot();
            drop(table);
            if routing.backends.iter().any(|b| b.config.health_path.is_some() || b.config.queue_path.is_some()) {
                tokio::select! {
                    result = changes.changed() => if result.is_err() { break },
                    () = async {
                        probe_all(&routing, &client).await;
                        routing.sweep();
                        tokio::time::sleep(Duration::from_millis(routing.config.transport.health_interval_ms)).await;
                    } => {}
                }
            } else if changes.changed().await.is_err() {
                break;
            }
        }
    })
}

async fn probe_all(routing: &Routing, client: &reqwest::Client) {
    for backend in &routing.backends {
        for (path, is_queue) in [(&backend.config.health_path, false), (&backend.config.queue_path, true)] {
            let Some(path) = path else { continue };
            let Ok(mut url) = reqwest::Url::parse(&backend.config.base_url) else { continue };
            url.set_path(path);
            let mut headers = HeaderMap::new();
            backend.auth_headers(backend.config.apis[0], &mut headers);
            let response = client.get(url).headers(headers).timeout(Duration::from_millis(routing.config.transport.health_timeout_ms)).send().await;
            if is_queue {
                let mut queue = 0;
                if let Ok(res) = response
                    && res.status().is_success()
                    && res.content_length().is_some_and(|n| n <= 16384)
                    && let Ok(bytes) = res.bytes().await
                    && let Ok(v) = serde_json::from_slice::<Value>(&bytes)
                    && let Some(n) = v.get("queue").and_then(Value::as_u64)
                {
                    queue = n.min(usize::MAX as u64 / 4) as usize;
                }
                backend.queue.store(queue, Ordering::Relaxed);
            } else {
                let ready = response.is_ok_and(|r| r.status().is_success());
                let was = backend.ready.swap(ready, Ordering::Relaxed);
                if ready && !was {
                    // A backend came back: calls waiting for capacity may now go there.
                    routing.capacity_changed();
                }
            }
        }
    }
}
