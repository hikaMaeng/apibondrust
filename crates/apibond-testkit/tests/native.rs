//! Native protocols, bytes and headers through the event servers (ported
//! from the original `tests/proxy.rs`), plus large bodies as part series.

mod support;

use serde_json::{Value, json};
use support::Fixture;

/// Original `native_protocols_and_multimodal_bytes`: every inference path,
/// 1 MiB of base64, escapes and unknown fields reach the backend byte for
/// byte, only the model rewritten.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn native_protocols_and_multimodal_bytes() {
    let f = Fixture::new().await;
    for path in ["/v1/chat/completions", "/v1/messages", "/v1/messages/count_tokens", "/v1/responses", "/v1/responses/compact", "/v1/responses/input_tokens"] {
        let raw = format!(
            r#"{{ "model" : "bonded-model", "messages":[{{"role":"user","content":[{{"type":"image","source":{{"type":"base64","data":"{}"}}}},{{"type":"text","text":"한글 😀 \\ \" escaped"}}]}}],"tools":[{{"type":"function","function":{{"name":"f","parameters":{{"example":{{"file_id":"ignore"}}}}}}}}],"metadata":{{"file_id":"ignore"}},"unknown":1.2300 }}"#,
            "A".repeat(1024 * 1024)
        );
        let result = f.client().post(format!("{}{path}?native=1", f.url())).header("content-type", "application/json; charset=utf-8").body(raw.clone()).send().await.unwrap();
        assert_eq!(result.status(), 200, "{}", result.text().await.unwrap());
        result.bytes().await.unwrap();
        let seen = f.seen().pop().unwrap();
        assert_eq!(seen.path, format!("{path}?native=1"));
        assert_eq!(seen.body.as_ref(), raw.replace("\"bonded-model\"", "\"actual-model\"").as_bytes());
    }
}

/// A body larger than one event (16 MiB) travels as a part series and
/// still reaches the backend byte for byte with the model rewritten.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bodies_larger_than_one_event_travel_as_a_part_series() {
    let f = Fixture::with(|c| {
        c.events.inline_body_bytes = 1024 * 1024;
        c.events.part_bytes = 512 * 1024;
    })
    .await;
    let raw = format!(r#"{{"model":"bonded-model","messages":[{{"role":"user","content":"{}"}}]}}"#, "B".repeat(20 * 1024 * 1024));
    let response = f.client().post(format!("{}/v1/chat/completions", f.url())).header("content-type", "application/json").body(raw.clone()).send().await.unwrap();
    assert_eq!(response.status(), 200, "{}", response.text().await.unwrap());
    response.bytes().await.unwrap();
    let seen = f.seen().pop().unwrap();
    assert_eq!(seen.body.len(), raw.len());
    assert_eq!(seen.body.as_ref(), raw.replace("\"bonded-model\"", "\"actual-model\"").as_bytes());
    let parts = std::fs::read_dir(&f.stack.worker.relay.events.parts_dir).map(|d| d.count()).unwrap_or(0);
    assert_eq!(parts, 0, "the consumed series is removed");
    f.wait_idle().await;
}

/// Original `raw_opt_in_and_native_errors_and_headers`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn raw_opt_in_and_native_errors_and_headers() {
    let f = Fixture::new().await;
    let raw = r#"{ "model":"actual-model", "unknown":{"huge":"data"} }"#;
    let res = f
        .client()
        .post(format!("{}/v1/chat/completions", f.url()))
        .header("content-type", "application/json")
        .header("x-apibond-model", "bonded-model")
        .header("x-apibond-raw", "true")
        .header("authorization", "Bearer router-secret")
        .header("x-api-key", "second-key")
        .body(raw)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 401);
    let res = f
        .client()
        .post(format!("{}/v1/chat/completions", f.url()))
        .header("content-type", "application/json")
        .header("x-apibond-model", "bonded-model")
        .header("x-apibond-raw", "true")
        .header("authorization", "Bearer router-secret")
        .header("connection", "x-secret-hop")
        .header("x-secret-hop", "remove")
        .body(raw)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    res.bytes().await.unwrap();
    let seen = f.seen().pop().unwrap();
    assert_eq!(seen.body, raw);
    for key in ["authorization", "x-api-key", "x-apibond-model", "x-apibond-raw", "x-secret-hop"] {
        assert!(!seen.headers.contains_key(key), "{key}");
    }
    for path in ["/v1/responses", "/v1/messages/count_tokens", "/v1/files"] {
        let res = f.post(path, json!({"model":"bonded-model"})).header("x-apibond-raw", "true").header("x-apibond-api", "openai").send().await.unwrap();
        assert!(res.status().is_client_error(), "{path}");
    }
    let res = f.post("/v1/chat/completions", json!({"model":"bonded-model","mode":"error"})).send().await.unwrap();
    assert_eq!(res.status(), 429);
    assert_eq!(res.headers()["retry-after"], "3");
    assert_eq!(res.text().await.unwrap(), "native error bytes");
    let res = f.post("/v1/chat/completions", json!({"model":"bonded-model","mode":"redirect"})).send().await.unwrap();
    assert_eq!(res.status(), 307);
}

/// Original `late_response_id_and_unexpected_encoding`: an id after 8 MiB of
/// output is still recorded (the response is streamed as fragments), and a
/// compressed state-producing response is refused with 502.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn late_response_id_and_unexpected_encoding() {
    let f = Fixture::new().await;
    let res = f.post("/v1/responses", json!({"model":"bonded-model","mode":"late_id"})).send().await.unwrap();
    let backend = res.headers()["x-apibond-backend"].clone();
    let bytes = res.bytes().await.unwrap();
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    let next = f.post("/v1/responses", json!({"model":"bonded-model","previous_response_id":v["id"]})).send().await.unwrap();
    assert_eq!(next.status(), 200);
    assert_eq!(next.headers()["x-apibond-backend"], backend);
    next.bytes().await.unwrap();
    let res = f.post("/v1/responses", json!({"model":"bonded-model","mode":"gzip"})).send().await.unwrap();
    assert_eq!(res.status(), 502);
    assert!(!res.headers().contains_key("content-encoding"));
}

/// Original `review_tool_arguments_and_null_fields_remain_opaque`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn review_tool_arguments_and_null_fields_remain_opaque() {
    let f = Fixture::new().await;
    let long = "x".repeat(600);
    for input in [json!({"type":7}), json!({"source":{"type":"file","file_id":"untracked-tool-argument"}}), json!({long:42})] {
        let body = json!({"model":"bonded-model","messages":[{"role":"assistant","content":[{"type":"tool_use","id":"t","name":"x","input":input}]}]});
        let original = body.to_string();
        let response = f.post("/v1/messages", body).send().await.unwrap();
        assert_eq!(response.status(), 200);
        response.bytes().await.unwrap();
        assert_eq!(f.seen().pop().unwrap().body.as_ref(), original.replace("bonded-model", "actual-model").as_bytes());
    }
    for body in [json!({"model":"bonded-model","messages":[],"tools":null}), json!({"model":"bonded-model","tools":[{"type":"code_interpreter","container":{"type":"auto","file_ids":null}}]})] {
        let response = f.post("/v1/chat/completions", body).send().await.unwrap();
        assert_eq!(response.status(), 200);
        response.bytes().await.unwrap();
    }
}

/// Original `review_resource_paths_cannot_normalize_outside_the_api`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn review_resource_paths_cannot_normalize_outside_the_api() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let f = Fixture::new().await;
    let addr = f.url().strip_prefix("http://").unwrap().to_owned();
    for path in ["/v1/responses/..", "/v1/responses/%2e%2e", "/v1/files/%2e%2e/content", "/v1/files/a%2fb/content", "/v1/responses/a%5cb"] {
        let mut socket = tokio::net::TcpStream::connect(&addr).await.unwrap();
        let request = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nx-apibond-model: bonded-model\r\nx-apibond-backend: server-a\r\nx-apibond-api: openai\r\nConnection: close\r\n\r\n");
        socket.write_all(request.as_bytes()).await.unwrap();
        let mut output = Vec::new();
        socket.read_to_end(&mut output).await.unwrap();
        assert!(output.starts_with(b"HTTP/1.1 400"), "{}", String::from_utf8_lossy(&output));
    }
    assert!(f.seen().is_empty());
    let r = f.client().post(format!("{}/v1/chat/completions", f.url())).header("content-type", "application/json").header("x-apibond-model", "bonded-model").body("{}").send().await.unwrap();
    assert_eq!(r.status(), 400);
}
