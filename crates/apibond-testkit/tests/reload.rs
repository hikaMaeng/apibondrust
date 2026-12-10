use apibond_config::{Binding, Config};
use apibond_testkit::serve::serve;
use apibond_testkit::stack::Stack;
use axum::body::Body;
use axum::http::StatusCode;
use axum::{
    Json, Router,
    routing::{get, post},
};
use bytes::Bytes;
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, Ordering},
};
use std::time::Duration;
use tokio::sync::Notify;

const TOKEN: &str = "reload-test-token";

struct Management {
    path: PathBuf,
}

impl Management {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("apibond-reload-{}-{}.json", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(name);
        std::fs::File::create_new(&path).unwrap();
        Self { path }
    }

    async fn start(&self, config: Config) -> Stack {
        let env = [("APIBOND_ADMIN_TOKEN".into(), TOKEN.into())].into();
        Stack::start_with_admin(config, env, 1, self.path.clone()).await
    }

    fn request(&self, stack: &Stack) -> reqwest::RequestBuilder {
        stack.client.post(format!("{}/admin/reload", stack.proxy.url))
    }

    fn save(&self, config: &Config) {
        std::fs::write(&self.path, serde_json::to_vec(config).unwrap()).unwrap();
    }

    async fn reload(&self, stack: &Stack) -> (u16, Value) {
        let result = self.request(stack).bearer_auth(TOKEN).send().await.unwrap();
        let status = result.status().as_u16();
        (status, serde_json::from_str(&result.text().await.unwrap()).unwrap())
    }
}

impl Drop for Management {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn config(url: &str, api: &str) -> Config {
    serde_json::from_value(json!({
        "schema_version":1,"listen":"127.0.0.1:0","inbound_auth":{"mode":"none"},
        "backends":{"old":{"base_url":format!("{url}/v1"),"apis":[api],"capacity":2}},
        "models":{"public":{"backends":[{"backend":"old","model":"old-model"}]}}
    }))
    .unwrap()
}

fn add_node(config: &mut Config, url: &str) {
    let mut backend = config.backends["old"].clone();
    backend.base_url = format!("{url}/v1");
    backend.capacity = 1;
    config.backends.insert("added".into(), backend);
    config.models.get_mut("public").unwrap().backends.push(Binding { backend: "added".into(), model: "new-model".into(), priority: None, capabilities: None });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn admin_reloads_priorities_for_new_sessions_and_keeps_the_existing_pin() {
    async fn chat(Json(input): Json<Value>) -> Json<Value> {
        Json(json!({"model": input["model"], "choices": []}))
    }
    let old = serve(Router::new().route("/v1/chat/completions", post(chat))).await;
    let added = serve(Router::new().route("/v1/chat/completions", post(chat))).await;
    let mut config = config(&old.url, "openai");
    add_node(&mut config, &added.url);
    let admin = Management::new();
    let stack = admin.start(config).await;

    let check = |session, expected| {
        let request = stack.post("/v1/chat/completions", json!({"model":"public"})).header("x-session-id", session);
        async move {
            let response = request.send().await.unwrap();
            assert_eq!(response.status(), 200);
            assert_eq!(response.headers()["x-apibond-backend"], expected);
            response.bytes().await.unwrap();
        }
    };
    check("existing", "old").await;
    let mut config = stack.worker.routing.snapshot().config.clone();
    let bindings = &mut config.models.get_mut("public").unwrap().backends;
    bindings[0].priority = Some(i64::MAX);
    bindings[1].priority = Some(i64::MIN);
    admin.save(&config);
    let (status, result) = admin.reload(&stack).await;
    assert_eq!(status, 200, "{result}");
    assert_eq!(result["changed_backends"], json!([]));
    assert_eq!(result["changed_models"], json!(["public"]));
    check("new", "added").await;
    check("existing", "old").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn admin_reloads_embeddings_with_health_gating_and_keeps_the_public_catalog() {
    async fn embeddings(Json(input): Json<Value>) -> Json<Value> {
        Json(json!({"model":input["model"],"data":[{"embedding":vec![0.25;768]}]}))
    }
    let old = serve(Router::new().route("/v1/embeddings", post(embeddings))).await;
    let ready = Arc::new(AtomicBool::new(false));
    let new = serve(Router::new().route("/v1/embeddings", post(embeddings)).route(
        "/v1/models",
        get({
            let ready = ready.clone();
            move || async move { if ready.load(Ordering::Relaxed) { StatusCode::OK } else { StatusCode::SERVICE_UNAVAILABLE } }
        }),
    ))
    .await;
    let mut initial = config(&old.url, "embeddings");
    initial.transport.health_interval_ms = 30;
    let admin = Management::new();
    let stack = admin.start(initial).await;
    let models_url = format!("{}/v1/models", stack.proxy.url);
    let catalog = stack.client.get(&models_url).send().await.unwrap().text().await.unwrap();
    let initial_config = stack.worker.routing.snapshot().config.clone();
    let initial_hash = stack.status().await["config"]["sha256"].clone();
    assert_eq!(admin.request(&stack).send().await.unwrap().status(), 401);
    assert_eq!(admin.request(&stack).bearer_auth("incorrect").send().await.unwrap().status(), 401);
    std::fs::write(&admin.path, b"{").unwrap();
    assert_eq!(admin.reload(&stack).await.0, 422);
    assert_eq!(stack.status().await["config"]["sha256"], initial_hash);

    let mut candidate = initial_config.clone();
    add_node(&mut candidate, &new.url);
    candidate.backends.get_mut("added").unwrap().health_path = Some("/v1/models".into());
    admin.save(&candidate);
    let (status, result) = admin.reload(&stack).await;
    assert_eq!(status, 200, "{result}");
    assert_eq!(result["changed"], true);
    assert_eq!(result["changed_backends"], json!(["added"]));
    assert_eq!(result["changed_models"], json!(["public"]));
    assert_eq!(result["call_slots"], 2);
    assert_eq!(stack.status().await["config"]["sha256"], result["sha256"]);
    let (status, repeated) = admin.reload(&stack).await;
    assert_eq!(status, 200);
    assert_eq!(repeated["changed"], false);
    assert_eq!(repeated["sha256"], result["sha256"]);

    let send = |backend| stack.post("/v1/embeddings", json!({"model":"public","input":"reload check"})).header("x-apibond-backend", backend);
    assert_eq!(send("added").send().await.unwrap().status(), 503);
    assert_eq!(send("old").send().await.unwrap().status(), 200);
    ready.store(true, Ordering::Relaxed);
    tokio::time::timeout(Duration::from_secs(5), async {
        while !stack.worker.routing.snapshot().backends[0].available() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let response = send("added").send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["x-apibond-backend"], "added");
    let body: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(body["model"], "new-model");
    assert_eq!(body["data"][0]["embedding"].as_array().unwrap().len(), 768);
    assert_eq!(stack.client.get(&models_url).send().await.unwrap().text().await.unwrap(), catalog);

    candidate.models.insert("new-alias".into(), candidate.models["public"].clone());
    candidate.events.slots = Some(3);
    admin.save(&candidate);
    let (status, rejected) = admin.reload(&stack).await;
    assert_eq!(status, 409);
    assert_eq!(rejected["fields"], json!(["events", "public_models"]));
    assert_eq!(stack.status().await["config"]["sha256"], result["sha256"]);
    admin.save(&initial_config);
    assert_eq!(admin.reload(&stack).await.0, 200);
    assert_eq!(send("added").send().await.unwrap().status(), 400);
    assert_eq!(send("old").send().await.unwrap().status(), 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn waiting_calls_see_reload_while_the_original_stream_and_pin_survive() {
    let finish = Arc::new(Notify::new());
    let old = serve(Router::new().route(
        "/v1/chat/completions",
        post({
            let finish = finish.clone();
            move || async move {
                let body = async_stream::stream! {
                    yield Ok::<_, std::io::Error>(Bytes::from_static(b"data: parked\n\n"));
                    finish.notified().await;
                    yield Ok(Bytes::from_static(b"data: [DONE]\n\n"));
                };
                ([("content-type", "text/event-stream")], Body::from_stream(body))
            }
        }),
    ))
    .await;
    let new = serve(Router::new().route("/v1/chat/completions", post(|| async { "new backend" }))).await;
    let mut initial = config(&old.url, "openai");
    initial.backends.get_mut("old").unwrap().capacity = 1;
    initial.events.slots = Some(4);
    let admin = Management::new();
    let stack = admin.start(initial).await;
    let post = || stack.post("/v1/chat/completions", json!({"model":"public","stream":true}));
    let response = post().header("x-session-id", "fixed").send().await.unwrap();
    assert_eq!(response.headers()["x-apibond-backend"], "old");
    let mut body = response.bytes_stream();
    assert!(body.next().await.unwrap().unwrap().starts_with(b"data: parked"));
    let request = post();
    let waiting = tokio::spawn(async move { request.send().await.unwrap() });
    tokio::time::timeout(Duration::from_secs(5), async {
        while stack.status().await["events"]["calls_per_server"]["s0"].as_u64().unwrap_or(0) < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(!waiting.is_finished());

    let mut candidate = stack.worker.routing.snapshot().config.clone();
    add_node(&mut candidate, &new.url);
    admin.save(&candidate);
    assert_eq!(admin.reload(&stack).await.0, 200);
    let response = tokio::time::timeout(Duration::from_secs(5), waiting).await.unwrap().unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["x-apibond-backend"], "added");
    response.bytes().await.unwrap();
    assert_eq!(stack.status().await["backends"][1]["active"], 1);

    finish.notify_one();
    assert!(body.next().await.unwrap().unwrap().starts_with(b"data: [DONE]"));
    assert!(body.next().await.is_none());
    let response = post().header("x-session-id", "fixed").send().await.unwrap();
    assert_eq!(response.headers()["x-apibond-backend"], "old");
    let mut body = response.bytes_stream();
    assert!(body.next().await.unwrap().unwrap().starts_with(b"data: parked"));
    candidate.backends.remove("old");
    candidate.models.get_mut("public").unwrap().backends.retain(|binding| binding.backend != "old");
    admin.save(&candidate);
    assert_eq!(admin.reload(&stack).await.0, 200);
    let response = tokio::time::timeout(Duration::from_secs(2), post().header("x-session-id", "fixed").send()).await.unwrap().unwrap();
    assert_eq!(response.headers()["x-apibond-backend"], "added");
    response.bytes().await.unwrap();
    finish.notify_one();
    assert!(body.next().await.unwrap().unwrap().starts_with(b"data: [DONE]"));
    assert!(body.next().await.is_none());
    stack.wait_idle().await;
}
