//! The original benchmark's fake upstream (`examples/bench.rs` `upstream`):
//! reads and discards the body, then answers by query string —
//! `stream=1`: 50 SSE events paced 2 ms, each stamped with its send time;
//! `slow=1`: 625 MiB of bytes (a slow-client fixture); otherwise `{"ok":true}`.

use axum::{
    Router,
    body::{Body, Bytes},
    extract::Request,
    response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use std::time::Duration;

pub fn router() -> Router {
    Router::new().fallback(upstream)
}

async fn upstream(request: Request) -> Response {
    let streaming = request.uri().query() == Some("stream=1");
    let slow = request.uri().query() == Some("slow=1");
    let mut input = request.into_body().into_data_stream();
    let mut count = 0usize;
    while let Some(chunk) = input.next().await {
        if chunk.is_err() {
            break;
        }
        count += 1;
        if count.is_multiple_of(4) {
            tokio::task::yield_now().await;
        }
    }
    if slow {
        let chunk = Bytes::from(vec![b'x'; 65536]);
        let output = async_stream::stream! { for _ in 0..10000 { yield Ok::<_, std::io::Error>(chunk.clone()); } };
        return ([("content-type", "application/octet-stream")], Body::from_stream(output)).into_response();
    }
    if streaming {
        let stream = async_stream::stream! {
            for _ in 0..50 {
                let sent = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros() as u64).unwrap_or(0);
                yield Ok::<_, std::io::Error>(Bytes::from(format!("data: {{\"text\":\"fixture\",\"sent_us\":{sent}}}\n\n")));
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        };
        ([("content-type", "text/event-stream")], Body::from_stream(stream)).into_response()
    } else {
        ([("content-type", "application/json")], "{\"ok\":true}").into_response()
    }
}
