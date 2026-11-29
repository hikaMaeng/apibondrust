//! State ownership — Responses ids and file ids — tracked by the worker,
//! with its 409s (ported from the original `tests/proxy.rs`).

mod support;

use serde_json::{Value, json};
use support::Fixture;

/// Original `response_ids_native_lifecycle_and_unknown_state`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn response_ids_native_lifecycle_and_unknown_state() {
    let f = Fixture::new().await;
    for streaming in [false, true] {
        let response = f.post("/v1/responses", json!({"model":"bonded-model","stream":streaming})).header("accept-encoding", "gzip").send().await.unwrap();
        let backend = response.headers()["x-apibond-backend"].to_str().unwrap().to_string();
        let raw = response.text().await.unwrap();
        let id =
            if streaming { raw.split("\"id\":\"").nth(1).unwrap().split('"').next().unwrap().to_string() } else { serde_json::from_str::<Value>(&raw).unwrap()["id"].as_str().unwrap().to_string() };
        let next = f.post("/v1/responses", json!({"model":"bonded-model","previous_response_id":id})).send().await.unwrap();
        assert_eq!(next.status(), 200);
        assert_eq!(next.headers()["x-apibond-backend"], backend.as_str());
        next.bytes().await.unwrap();
        for (method, suffix) in [("GET", ""), ("DELETE", ""), ("GET", "/input_items"), ("POST", "/cancel")] {
            let result = f.client().request(method.parse().unwrap(), format!("{}/v1/responses/{id}{suffix}", f.url())).send().await.unwrap();
            assert_eq!(result.status(), 200, "{method} {suffix}");
            assert_eq!(result.headers()["x-apibond-backend"], backend.as_str());
            result.bytes().await.unwrap();
        }
    }
    assert!(f.seen().iter().filter(|s| s.path == "/v1/responses").all(|s| s.headers["accept-encoding"] == "identity"));
    let count = f.seen().len();
    let unknown = f.post("/v1/responses", json!({"model":"bonded-model","previous_response_id":"unknown"})).send().await.unwrap();
    assert_eq!(unknown.status(), 409);
    assert_eq!(f.seen().len(), count);
}

/// Original `state_conflicts_and_untracked_handles_require_existing_pin`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn state_conflicts_and_untracked_handles_require_existing_pin() {
    let f = Fixture::new().await;
    let res = f.post("/v1/responses", json!({"model":"bonded-model"})).header("x-apibond-backend", "server-a").send().await.unwrap();
    let id: Value = serde_json::from_str(&res.text().await.unwrap()).unwrap();
    let res = f.post("/v1/responses", json!({"model":"bonded-model","previous_response_id":id["id"]})).header("x-apibond-backend", "server-b").send().await.unwrap();
    assert_eq!(res.status(), 409);
    for mut body in [json!({"conversation":"conv_unknown"}), json!({"input":[{"type":"item_reference","id":"msg_unknown"}]}), json!({"input":[{"type":"input_image","file_id":"file_unknown"}]})] {
        body["model"] = json!("bonded-model");
        let count = f.seen().len();
        let res = f.post("/v1/responses", body.clone()).send().await.unwrap();
        assert_eq!(res.status(), 409);
        assert_eq!(f.seen().len(), count);
        let res = f.post("/v1/responses", body).header("x-apibond-backend", "server-a").send().await.unwrap();
        assert_eq!(res.status(), 200);
        res.bytes().await.unwrap();
    }
    let f = Fixture::with(|c| c.routing.max_state_entries = 1).await;
    let res = f.post("/v1/responses", json!({"model":"bonded-model"})).header("x-session-id", "stable").send().await.unwrap();
    let old: Value = serde_json::from_str(&res.text().await.unwrap()).unwrap();
    f.post("/v1/responses", json!({"model":"bonded-model"})).send().await.unwrap().bytes().await.unwrap();
    let res = f.post("/v1/responses", json!({"model":"bonded-model","previous_response_id":old["id"]})).header("x-session-id", "stable").send().await.unwrap();
    assert_eq!(res.status(), 200);
    res.bytes().await.unwrap();
}

/// Original `files_upload_reference_and_content`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn files_upload_reference_and_content() {
    let f = Fixture::new().await;
    for family in ["openai", "anthropic"] {
        let multipart = "--test\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.pdf\"\r\nContent-Type: application/pdf\r\n\r\n%PDF-1.7 native bytes\r\n--test--\r\n";
        let res = f
            .client()
            .post(format!("{}/v1/files", f.url()))
            .header("x-apibond-model", "bonded-model")
            .header("x-apibond-api", family)
            .header("content-type", "multipart/form-data; boundary=test")
            .body(multipart)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        let backend = res.headers()["x-apibond-backend"].clone();
        let id: Value = serde_json::from_str(&res.text().await.unwrap()).unwrap();
        let bodies = if family == "openai" {
            vec![json!({"type":"input_file","file_id":id["id"]}), json!({"type":"input_image","file_id":id["id"]})]
        } else {
            vec![json!({"type":"container_upload","file_id":id["id"]}), json!({"type":"document","source":{"type":"file","file_id":id["id"]}})]
        };
        for content in bodies {
            let (path, body) = if family == "openai" {
                ("/v1/responses", json!({"model":"bonded-model","input":[{"role":"user","content":[content]}]}))
            } else {
                ("/v1/messages", json!({"model":"bonded-model","messages":[{"role":"user","content":[content]}]}))
            };
            let res = f.post(path, body).send().await.unwrap();
            assert_eq!(res.status(), 200);
            assert_eq!(res.headers()["x-apibond-backend"], backend);
            res.bytes().await.unwrap();
        }
        let res = f.client().get(format!("{}/v1/files/{}/content?download=1", f.url(), id["id"].as_str().unwrap())).header("x-apibond-api", family).send().await.unwrap();
        assert_eq!(res.status(), 200);
        assert_eq!(res.text().await.unwrap(), "file bytes");
        assert!(f.seen().iter().any(|s| s.path == "/v1/files" && s.body == multipart));
    }
}

/// A large upload (a known length above the inline size) goes out as parts
/// while it is read, and reaches the backend byte for byte.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_large_upload_streams_as_parts() {
    let f = Fixture::with(|c| {
        c.events.inline_body_bytes = 256 * 1024;
        c.events.part_bytes = 100 * 1024;
    })
    .await;
    let mut multipart = b"--test\r\nContent-Disposition: form-data; name=\"file\"; filename=\"big.bin\"\r\n\r\n".to_vec();
    multipart.extend((0..3_000_000u32).map(|i| (i % 251) as u8));
    multipart.extend_from_slice(b"\r\n--test--\r\n");
    let res = f
        .client()
        .post(format!("{}/v1/files", f.url()))
        .header("x-apibond-model", "bonded-model")
        .header("x-apibond-api", "openai")
        .header("content-type", "multipart/form-data; boundary=test")
        .body(multipart.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    res.bytes().await.unwrap();
    assert!(f.seen().iter().any(|s| s.path == "/v1/files" && s.body.as_ref() == multipart.as_slice()));
}

/// Original `default_no_header_timeout_and_family_conflict`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn default_no_header_timeout_and_family_conflict() {
    let f = Fixture::with(|c| {
        c.transport.connect_timeout_ms = 1000;
        c.backends.get_mut("server-a").unwrap().apis = vec![apibond_config::Api::Openai];
    })
    .await;
    let res = f.post("/v1/chat/completions", json!({"model":"bonded-model","mode":"headers_late"})).header("x-session-id", "family").header("x-apibond-backend", "server-a").send().await.unwrap();
    assert_eq!(res.status(), 200);
    res.bytes().await.unwrap();
    assert!(f.stack.worker.routing.snapshot().backends[0].available());
    let res = f.post("/v1/messages", json!({"model":"bonded-model"})).header("x-session-id", "family").send().await.unwrap();
    assert_eq!(res.status(), 409);
    let res = f.client().get(format!("{}/v1/files", f.url())).send().await.unwrap();
    assert_eq!(res.status(), 400);
    let res = f.client().get(format!("{}/v1/files", f.url())).header("x-apibond-api", "openai").header("anthropic-version", "2023-06-01").send().await.unwrap();
    assert_eq!(res.status(), 400);
}
