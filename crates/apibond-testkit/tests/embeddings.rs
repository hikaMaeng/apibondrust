//! Embeddings (ported from the original `tests/embeddings.rs`).

use apibond_config::Config;
use apibond_testkit::embed::{self, Calls};
use apibond_testkit::serve::{Server, serve};
use apibond_testkit::stack::Stack;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::Ordering;

struct Fixture {
    stack: Stack,
    _upstream: Server,
    calls: Calls,
}

impl Fixture {
    async fn new(api: &str) -> Self {
        let calls = Calls::default();
        let backend = serve(embed::router(calls.clone())).await;
        let config: Config = serde_json::from_value(json!({
            "schema_version":1,"listen":"127.0.0.1:0","inbound_auth":{"mode":"none"},
            "backends":{"node":{"base_url":format!("{}/v1",backend.url),"apis":[api],"auth":{"scheme":"none"}}},
            "models":{"bonded-embedding":{"backends":[{"backend":"node","model":"upstream-embed"}]}}
        }))
        .unwrap();
        let stack = Stack::start(config, HashMap::new(), 1).await;
        Self { stack, _upstream: backend, calls }
    }

    fn post(&self, path: &str, body: impl Into<reqwest::Body>) -> reqwest::RequestBuilder {
        self.stack.client.post(format!("{}{path}", self.stack.proxy.url)).header("content-type", "application/json").body(body)
    }

    async fn assert_idle(&self) {
        self.stack.wait_idle().await;
        assert_eq!(self.stack.worker.routing.snapshot().backends[0].active.load(Ordering::Relaxed), 0);
        assert_eq!(self.stack.gateway.buffer.available_permits(), self.stack.gateway.config.limits.buffered_json_budget_bytes);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn embeddings_endpoint_requires_its_own_capability() {
    let chat = Fixture::new("openai").await;
    let denied = chat.post("/v1/embeddings", r#"{"model":"bonded-embedding","input":"text"}"#).send().await.unwrap();
    assert_eq!(denied.status(), 503);
    assert!(chat.calls.lock().unwrap().is_empty());
    let embedding = Fixture::new("embeddings").await;
    for path in ["/v1/chat/completions", "/v1/messages", "/v1/responses"] {
        let denied = embedding.post(path, r#"{"model":"bonded-embedding","input":"text"}"#).send().await.unwrap();
        assert_eq!(denied.status(), 503, "{path}");
    }
    assert!(embedding.calls.lock().unwrap().is_empty());
    let models = embedding.stack.client.get(format!("{}/v1/models", embedding.stack.proxy.url)).send().await.unwrap().text().await.unwrap();
    let models: Value = serde_json::from_str(&models).unwrap();
    assert_eq!(models["data"][0]["apibond"]["apis"], json!(["embeddings"]));
    assert_eq!(embedding.stack.client.get(format!("{}/v1/embeddings", embedding.stack.proxy.url)).send().await.unwrap().status(), 404);
    embedding.assert_idle().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn embeddings_preserve_single_and_batch_inputs_without_splitting() {
    let f = Fixture::new("embeddings").await;
    for (input, expected) in [(json!("타입스크립트의 특징을 설명하라"), 1), (json!(["타입스크립트", "러스트", "파이썬"]), 3), (json!([11, 22, 33]), 1), (json!([[11, 22], [33, 44]]), 2)]
    {
        let before = f.calls.lock().unwrap().len();
        let original = format!(
            "{{ \"model\" : \"bonded-embedding\", \"input\" : {}, \"dimensions\":2, \"encoding_format\":\"float\", \"user\":\"end-user\", \"unknown\":1.2300 }}",
            serde_json::to_string(&input).unwrap()
        );
        let response = f.post("/v1/embeddings?trace=kept", original.clone()).header("authorization", "Bearer caller-secret").send().await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["x-apibond-backend"], "node");
        assert_eq!(response.headers()["x-native"], "embedding");
        let raw = response.text().await.unwrap();
        assert!(raw.starts_with(" {\"object\":\"list\""));
        assert!(raw.ends_with('\n'));
        let value: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(value["data"].as_array().unwrap().len(), expected);
        assert_eq!(value["usage"], json!({"prompt_tokens":17,"total_tokens":17}));
        for index in 0..expected {
            assert_eq!(value["data"][index]["index"], index);
            assert_eq!(value["data"][index]["embedding"], json!([index as f64 + 0.25, -0.5]));
        }
        {
            let seen = f.calls.lock().unwrap();
            assert_eq!(seen.len(), before + 1, "a batch must be one upstream request");
            assert_eq!(seen.last().unwrap().path, "/v1/embeddings?trace=kept");
            assert_eq!(seen.last().unwrap().body.as_ref(), original.replace("bonded-embedding", "upstream-embed").as_bytes());
            assert!(!seen.last().unwrap().headers.contains_key("authorization"));
        }
        f.assert_idle().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn embeddings_options_and_extensions_remain_opaque() {
    let f = Fixture::new("embeddings").await;
    let small = r#"{ "model":"bonded-embedding", "input":["typescript","rust"], "encoding_format":"base64", "previous_response_id":17, "conversation":"not-a-routing-handle", "tools":{"extension":true}, "echo":"bonded-embedding" }"#;
    for body in [small.to_string(), small.replace("typescript", &"t".repeat(1024 * 1024))] {
        let response = f.post("/v1/embeddings", body.clone()).send().await.unwrap();
        assert_eq!(response.status(), 200);
        let output: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
        assert_eq!(output["data"].as_array().unwrap().len(), 2);
        assert_eq!(output["data"][0]["embedding"], "AACAPwAAAEA=");
        assert_eq!(f.calls.lock().unwrap().last().unwrap().body.as_ref(), body.replacen("bonded-embedding", "upstream-embed", 1).as_bytes());
        assert_eq!(f.stack.status().await["state_entries"], 0);
        f.assert_idle().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn embeddings_native_errors_and_invalid_json_are_preserved_or_rejected() {
    let f = Fixture::new("embeddings").await;
    let response = f.post("/v1/embeddings", r#"{"model":"bonded-embedding","input":[]}"#).send().await.unwrap();
    assert_eq!(response.status(), 400);
    assert_eq!(response.headers()["x-native"], "empty-batch");
    assert_eq!(response.text().await.unwrap(), "{\"error\":{\"message\":\"input cannot be empty\",\"type\":\"native_error\"}}");
    let response = f.post("/v1/embeddings", r#"{"model":"bonded-embedding","input":"native-rate-limit"}"#).send().await.unwrap();
    assert_eq!(response.status(), 429);
    assert_eq!(response.headers()["retry-after"], "7");
    assert_eq!(response.text().await.unwrap(), "{ \"error\": {\"message\":\"native limit\"} }");
    let calls = f.calls.lock().unwrap().len();
    for body in ["{", r#"{"model":"bonded-embedding","model":"another","input":"text"}"#, r#"{"input":"text"}"#] {
        assert_eq!(f.post("/v1/embeddings", body).send().await.unwrap().status(), 400);
    }
    assert_eq!(f.calls.lock().unwrap().len(), calls);
    let raw = f.post("/v1/embeddings", r#"{"model":"upstream-embed","input":"text"}"#).header("x-apibond-raw", "true").header("x-apibond-model", "bonded-embedding").send().await.unwrap();
    assert_eq!(raw.status(), 400);
    f.assert_idle().await;
}
