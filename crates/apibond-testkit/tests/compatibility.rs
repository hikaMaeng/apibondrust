mod support;

use apibond_config::{Capability, Config};
use apibond_testkit::serve::{Server, serve};
use apibond_testkit::stack::Stack;
use axum::{
    Json, Router,
    body::{Bytes, to_bytes},
    extract::{Request, State},
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::collections::HashMap;

struct Fixture {
    stack: Stack,
    _a: Server,
    _b: Server,
}

impl Fixture {
    async fn new(change: impl FnOnce(&mut Config)) -> Self {
        let a = serve(Router::new().fallback(upstream).with_state("a")).await;
        let b = serve(Router::new().fallback(upstream).with_state("b")).await;
        let mut config = support::config(&a.url, &b.url);
        change(&mut config);
        let stack = Stack::start(config, HashMap::new(), 1).await;
        Self { stack, _a: a, _b: b }
    }

    fn get(&self, path: &str) -> reqwest::RequestBuilder {
        self.stack.client.get(format!("{}{path}", self.stack.proxy.url))
    }

    fn post(&self, path: &str, body: Value) -> reqwest::RequestBuilder {
        self.stack.post(path, body)
    }
}

async fn upstream(State(id): State<&'static str>, request: Request) -> Response {
    let path = request.uri().path().to_owned();
    let method = request.method().clone();
    let query = request.uri().query().unwrap_or_default().to_owned();
    let body = to_bytes(request.into_body(), 2 * 1024 * 1024).await.unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap_or_default();
    let key = |prefix: &str| format!("{prefix}_{id}");
    if path == "/v1/chat/completions" {
        if method == Method::GET {
            if query.contains("model=") && !query.contains("model=actual-model") {
                return StatusCode::BAD_REQUEST.into_response();
            }
            return Json(json!({"object":"list","data":[{"id":key("chatcmpl"),"created":if id=="a" {2} else {1}}],"has_more":false})).into_response();
        }
        if value["stream"] == true {
            let data = format!("data: {{\"id\":\"chatcmpl_{id}\",\"choices\":[{{\"delta\":{{\"audio\":{{\"id\":\"audio_{id}\"}}}}}}]}}\n\ndata: [DONE]\n\n");
            return ([("content-type", "text/event-stream")], data).into_response();
        }
        if let Some(audio) = value["messages"].as_array().and_then(|messages| messages.iter().find_map(|message| message["audio"]["id"].as_str()))
            && audio != key("audio")
        {
            return StatusCode::NOT_FOUND.into_response();
        }
        return Json(json!({"id":key("chatcmpl"),"choices":[{"message":{"audio":{"id":key("audio"),"data":"AQID"}}}]})).into_response();
    }
    if path == "/v1/messages" {
        if value["container"]["id"].as_str().is_some_and(|owner| owner != key("container")) {
            return StatusCode::NOT_FOUND.into_response();
        }
        return Json(json!({"id":key("msg"),"container":{"id":key("container")},"content":[{"type":"code_execution_tool_result","content":{"type":"code_execution_result","content":[{"type":"code_execution_output","file_id":key("file_generated")}]}}]})).into_response();
    }
    if path == "/v1/messages/batches" && method == Method::POST {
        return Json(json!({"id":key("msgbatch"), "model_0":value["requests"][0]["params"]["model"], "model_1":value["requests"][1]["params"]["model"]})).into_response();
    }
    if path == "/v1/conversations" {
        return Json(json!({"id":key("conv")})).into_response();
    }
    if path == "/v1/responses" {
        return Json(json!({"id":key("resp"),"output":[{"id":key("msg")}]})).into_response();
    }
    if path == "/v1/uploads" {
        return Json(json!({"id":key("upload")})).into_response();
    }
    if path.starts_with("/v1/uploads/") && path.ends_with("/parts") {
        return Json(json!({"id":key("part")})).into_response();
    }
    if path.starts_with("/v1/uploads/") && path.ends_with("/complete") {
        return Json(json!({"id":key("upload"),"file":{"id":key("file_uploaded")}})).into_response();
    }
    if path == "/v1/files" && method == Method::POST {
        return Json(json!({"id":key("file_raw")})).into_response();
    }
    if path.starts_with("/v1/files/") && path.ends_with("/content") {
        return ([("content-type", "application/octet-stream")], Bytes::from_static(b"\0\xFFbinary")).into_response();
    }
    if path == "/v1/audio/transcriptions" {
        return ([("content-type", "application/octet-stream")], body).into_response();
    }
    if path == "/v1/audio/speech" {
        return ([("content-type", "audio/wav")], Bytes::from_static(b"RIFF\0\xFF")).into_response();
    }
    Json(json!({"backend":id,"model":value["model"],"path":path})).into_response()
}

fn backend(response: &reqwest::Response) -> &str {
    response.headers()["x-apibond-backend"].to_str().unwrap()
}

async fn value(response: reqwest::Response) -> Value {
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, 200, "{text}");
    serde_json::from_str(&text).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chat_tool_capability_and_audio_followup_choose_the_correct_backend() {
    let f = Fixture::new(|config| {
        let pool = &mut config.models.get_mut("bonded-model").unwrap().backends;
        pool[0].capabilities = Some(vec![Capability::Tools, Capability::AudioOutput]);
        pool[1].capabilities = Some(vec![Capability::AudioOutput]);
    })
    .await;
    let path = "/v1/chat/completions";
    let request = json!({"model":"bonded-model","messages":[{"role":"user","content":"x"}],"tools":[{"type":"function","function":{"name":"lookup"}}]});
    let response = f.post(path, request).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(backend(&response), "server-a");
    response.bytes().await.unwrap();
    for stream in [false, true] {
        let response = f.post(path, json!({"model":"bonded-model","stream":stream,"modalities":["audio"]})).header("x-apibond-backend", "server-a").send().await.unwrap();
        assert_eq!(response.status(), 200);
        assert!(response.text().await.unwrap().contains("audio_a"));
        let response = f.post(path, json!({"model":"bonded-model","messages":[{"role":"assistant","audio":{"id":"audio_a"}},{"role":"user","content":"continue"}]})).send().await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(backend(&response), "server-a");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sdk_state_handles_return_to_their_owner() {
    let f = Fixture::new(|_| {}).await;
    let first = f
        .post("/v1/messages", json!({"model":"bonded-model","container":{"skills":[{"type":"anthropic","skill_id":"xlsx"}]},"max_tokens":64,"messages":[{"role":"user","content":"x"}]}))
        .header("anthropic-version", "2023-06-01")
        .send()
        .await
        .unwrap();
    let owner = backend(&first).to_owned();
    let message = value(first).await;
    let follow = f.post("/v1/messages", json!({"model":"bonded-model","container":message["container"]["id"],"max_tokens":64,"messages":[{"role":"user","content":"continue"}]})).send().await.unwrap();
    assert_eq!(follow.status(), 200);
    assert_eq!(backend(&follow), owner);
    let file = f.get(&format!("/v1/files/{}/content", message["content"][0]["content"]["content"][0]["file_id"].as_str().unwrap())).header("anthropic-version", "2023-06-01").send().await.unwrap();
    assert_eq!(backend(&file), owner);
    assert_eq!(file.bytes().await.unwrap().as_ref(), b"\0\xFFbinary");

    let conversation = f.post("/v1/conversations", json!({})).header("x-apibond-backend", "server-b").send().await.unwrap();
    let id = value(conversation).await["id"].clone();
    let response = f.post("/v1/responses", json!({"model":"bonded-model","conversation":id,"input":"hello"})).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(backend(&response), "server-b");
    assert_eq!(f.post("/v1/responses/input_tokens", json!({"input":"hello"})).send().await.unwrap().status(), 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chat_store_and_cross_backend_cursors_remain_usable() {
    let f = Fixture::new(|_| {}).await;
    let path = "/v1/chat/completions";
    for server in ["server-a", "server-b"] {
        let response = f.post(path, json!({"model":"bonded-model","store":true,"messages":[{"role":"user","content":"x"}]})).header("x-apibond-backend", server).send().await.unwrap();
        let id = value(response).await["id"].as_str().unwrap().to_owned();
        for suffix in ["", "/messages"] {
            let response = f.get(&format!("{path}/{id}{suffix}")).send().await.unwrap();
            assert_eq!(response.status(), 200);
            assert_eq!(backend(&response), server);
        }
        let response = value(f.post(&format!("{path}/{id}"), json!({"metadata":{"k":"v"}})).send().await.unwrap()).await;
        assert_eq!(response["backend"], &server[7..]);
        let response = f.stack.client.delete(format!("{}{path}/{id}", f.stack.proxy.url)).send().await.unwrap();
        assert_eq!(backend(&response), server);
    }
    let first = value(f.get(&format!("{path}?limit=1&model=bonded-model")).send().await.unwrap()).await;
    assert_eq!(first["data"][0]["id"], "chatcmpl_a");
    assert_eq!(first["has_more"], true);
    let second = value(f.get(&format!("{path}?limit=1&after=chatcmpl_a")).send().await.unwrap()).await;
    assert_eq!(second["data"][0]["id"], "chatcmpl_b");
    assert_eq!(second["has_more"], false);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn multipart_and_separate_sdk_endpoints_keep_binary_data() {
    let f = Fixture::new(|config| {
        let mut other = config.models["bonded-model"].clone();
        other.allow_raw = false;
        other.backends[0].model = "other-a".into();
        other.backends[1].model = "other-b".into();
        config.models.insert("other-model".into(), other);
        config.events.inline_body_bytes = 1024;
        config.events.part_bytes = 512;
    })
    .await;
    let file = (0..2048).map(|n| (n % 256) as u8).collect::<Vec<_>>();
    let multipart = |model: Option<&str>| {
        let mut body = b"--boundary\r\nContent-Disposition: form-data; name=\"file\"; filename=\"sample.wav\"\r\n\r\n".to_vec();
        body.extend_from_slice(&file);
        if let Some(model) = model {
            body.extend_from_slice(b"\r\n--boundary\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n");
            body.extend_from_slice(model.as_bytes());
        }
        body.extend_from_slice(b"\r\n--boundary--\r\n");
        body
    };
    let upload = |path: &str, model| f.stack.client.post(format!("{}{path}", f.stack.proxy.url)).header("content-type", "Multipart/Form-Data; boundary=boundary").body(multipart(model));
    let bytes = upload("/v1/audio/transcriptions", Some("bonded-model")).send().await.unwrap().bytes().await.unwrap();
    assert_eq!(bytes.as_ref(), multipart(Some("actual-model")));
    let upload_file = upload("/v1/files", None).send().await.unwrap();
    assert_eq!(upload_file.status(), 200);
    let upload_record =
        f.post("/v1/uploads", json!({"filename":"x","bytes":2048,"purpose":"user_data","mime_type":"application/octet-stream"})).header("x-apibond-backend", "server-b").send().await.unwrap();
    let id = value(upload_record).await["id"].as_str().unwrap().to_owned();
    let part = upload(&format!("/v1/uploads/{id}/parts"), None).send().await.unwrap();
    assert_eq!(backend(&part), "server-b");
    let part = value(part).await["id"].clone();
    let completed = value(f.post(&format!("/v1/uploads/{id}/complete"), json!({"part_ids":[part]})).send().await.unwrap()).await;
    let content = f.get(&format!("/v1/files/{}/content", completed["file"]["id"].as_str().unwrap())).send().await.unwrap();
    assert_eq!(backend(&content), "server-b");
    assert_eq!(content.bytes().await.unwrap().as_ref(), b"\0\xFFbinary");
    let spoken = f.post("/v1/audio/speech", json!({"model":"bonded-model","input":"x","voice":"alloy"})).send().await.unwrap();
    assert_eq!(spoken.bytes().await.unwrap().as_ref(), b"RIFF\0\xFF");
    assert_eq!(f.post("/v1/images/generations", json!({"prompt":"x"})).send().await.unwrap().status(), 200);
    assert_eq!(f.post("/v1/completions", json!({"model":"bonded-model","prompt":"x"})).send().await.unwrap().status(), 200);
    assert_eq!(f.get("/v1/models/bonded-model").send().await.unwrap().status(), 200);
    let batch = f.post("/v1/messages/batches",json!({"requests":[{"custom_id":"a","params":{"model":"bonded-model","messages":[{"role":"user","content":"x".repeat(2048)}]}},{"custom_id":"b","params":{"model":"other-model","messages":[{"role":"user","content":"y"}]}}]})).header("x-apibond-backend","server-b").send().await.unwrap();
    let batch = value(batch).await;
    assert_eq!(batch["model_0"], "actual-model");
    assert_eq!(batch["model_1"], "other-b");
    let fetched = f.get(&format!("/v1/messages/batches/{}", batch["id"].as_str().unwrap())).send().await.unwrap();
    assert_eq!(backend(&fetched), "server-b");
}
