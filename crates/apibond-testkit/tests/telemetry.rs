use apibond_config::Config;
use apibond_testkit::serve::serve;
use apibond_testkit::stack::{Stack, scratch};
use axum::{Json, Router, body::Body, response::Response, routing::post};
use bytes::Bytes;
use serde_json::{Value, json};
use std::io;
use std::time::Duration;

const TOKEN: &str = "test-telemetry-token";
const STREAM: &str = concat!("data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n", "data: {\"choices\":[],\"usage\":{\"completion_tokens\":1}}\n\n", "data: [DONE]\n\n");

async fn chat(Json(request): Json<Value>) -> Response {
    for field in ["max_tokens", "max_completion_tokens", "max_output_tokens"] {
        assert!(request.get(field).is_none());
    }
    if request["stream"] == true {
        let stream = async_stream::stream! {
            yield Ok::<_, io::Error>(Bytes::from_static(&STREAM.as_bytes()[..48]));
            tokio::time::sleep(Duration::from_millis(15)).await;
            yield Ok(Bytes::from_static(&STREAM.as_bytes()[48..]));
        };
        Response::builder().header("content-type", "text/event-stream").body(Body::from_stream(stream)).unwrap()
    } else {
        axum::response::IntoResponse::into_response(Json(json!({"choices":[],"usage":{"completion_tokens": 2}})))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn telemetry_preserves_http_body_drains_once_and_leaves_generation_limits_omitted() {
    let upstream = serve(Router::new().route("/v1/chat/completions", post(chat))).await;
    let config: Config = serde_json::from_value(json!({
        "schema_version": 1, "listen": "127.0.0.1:0", "inbound_auth": {"mode": "none"},
        "backends": {"fixture": {"base_url": format!("{}/v1", upstream.url), "apis": ["openai"], "capacity": 2}},
        "models": {"public": {"backends": [{"backend": "fixture", "model": "native"}]}}
    }))
    .unwrap();
    let stack = Stack::start_with_admin(config, [("APIBOND_ADMIN_TOKEN".into(), TOKEN.into())].into(), 1, scratch("telemetry").join("apibond.json")).await;
    let send = |stream| {
        stack
            .client
            .post(format!("{}/v1/chat/completions", stack.proxy.url))
            .header("content-type", "application/json")
            .body(json!({"model":"public", "stream":stream, "stream_options":{"include_usage":true}, "messages":[{"role":"user","content":"test"}]}).to_string())
    };
    let ordinary = send(false).send().await.unwrap();
    assert_eq!(ordinary.status(), 200);
    let length = ordinary.headers()["content-length"].to_str().unwrap().parse::<usize>().unwrap();
    assert_eq!(ordinary.bytes().await.unwrap().len(), length);
    let streaming = send(true).send().await.unwrap();
    assert_eq!(streaming.status(), 200);
    assert_eq!(streaming.text().await.unwrap(), STREAM);

    let drain = || stack.client.post(format!("{}/admin/telemetry/drain", stack.proxy.url));
    assert_eq!(drain().send().await.unwrap().status(), 401);
    let response = drain().bearer_auth(TOKEN).send().await.unwrap();
    let response: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    let records = response["records"].as_array().unwrap();
    assert_eq!(records.len(), 2);
    for record in records {
        assert_eq!(record["model"], "public");
        assert_eq!(record["backend"], "fixture");
        assert_eq!(record["outcome"], "complete");
        assert!(record["first_byte_ms"].is_u64());
    }
    assert_eq!(records[0]["output_tokens"], 2);
    assert_eq!(records[1]["output_tokens"], 1);
    let empty = drain().bearer_auth(TOKEN).send().await.unwrap().text().await.unwrap();
    assert_eq!(serde_json::from_str::<Value>(&empty).unwrap()["records"], json!([]));
}
