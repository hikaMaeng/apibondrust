mod support;

use apibond_config::{AutoMode, AutoRouting, LmStudio};
use apibond_testkit::serve::{Server, serve};
use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router, routing::post};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::Fixture;

const CHAT: &str = "/v1/chat/completions";
const SESSION: &str = "x-apibond-session-id";
type Decisions = Arc<Mutex<Vec<Value>>>;

async fn decision(State(seen): State<Decisions>, headers: HeaderMap, Json(request): Json<Value>) -> Response {
    if headers.get("authorization").and_then(|value| value.to_str().ok()) != Some("Bearer lm-studio-test-token") {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let text = request["state"]["messages"][0]["content"].as_str().unwrap().to_owned();
    seen.lock().unwrap().push(request);
    let score = match text.as_str() {
        "slow" => {
            tokio::time::sleep(Duration::from_secs(1)).await;
            0.99
        }
        "out-of-range" => 1.5,
        "simple" => 0.99,
        _ => 0.2,
    };
    Json(json!({"answers":{"economy":{"noul":score}},"usage":{"input_tokens":30,"output_tokens":0}})).into_response()
}

async fn fixture(mode: AutoMode) -> (Fixture, Server, Decisions) {
    let seen = Decisions::default();
    let classifier = serve(Router::new().route("/v1/systemone", post(decision)).with_state(seen.clone())).await;
    let url = classifier.url.clone();
    let fixture = Fixture::build(
        move |config| {
            let mut baseline = config.models.remove("bonded-model").unwrap();
            let mut economy = baseline.clone();
            baseline.backends.truncate(1);
            baseline.backends[0].model = "standard-generator".into();
            economy.backends.remove(0);
            economy.backends[0].model = "economy-generator".into();
            config.models.insert("standard".into(), baseline);
            config.models.insert("economy".into(), economy);
            config.routing.auto = Some(AutoRouting {
                mode,
                baseline_model: "standard".into(),
                economy_model: "economy".into(),
                economy_threshold_bps: 9500,
                lm_studio: Some(LmStudio { base_url: url, model: "d3-lite".into(), token_env: Some("LM_STUDIO_TOKEN".into()), timeout_ms: 300, max_in_flight: 8, max_input_bytes: 512 }),
            });
        },
        [("LM_STUDIO_TOKEN".into(), "lm-studio-test-token".into())].into(),
        1,
    )
    .await;
    (fixture, classifier, seen)
}

fn chat(model: &str, prompt: &str) -> Value {
    json!({"model":model,"messages":[{"role":"user","content":prompt}]})
}

async fn response_backend(response: reqwest::Response) -> Value {
    assert_eq!(response.status(), 200);
    serde_json::from_str::<Value>(&response.text().await.unwrap()).unwrap()["backend"].clone()
}

#[tokio::test]
async fn system_one_routes_once_and_preserves_explicit_models_and_auto_session_affinity() {
    let (fixture, _classifier, seen) = fixture(AutoMode::Enforce).await;
    let models = fixture.client().get(format!("{}/v1/models/auto", fixture.url())).send().await.unwrap();
    assert_eq!(models.status(), 200);

    let mut simple = chat("auto", "simple");
    simple["user"] = json!("not-for-classification");
    simple["max_tokens"] = json!(100);
    let response = fixture.post(CHAT, simple.clone()).send().await.unwrap();
    let session = response.headers()[SESSION].clone();
    assert_eq!(response_backend(response).await, "b");
    assert_eq!(response_backend(fixture.post(CHAT, chat("auto", "hard")).header(SESSION, session).send().await.unwrap()).await, "b");
    assert_eq!(response_backend(fixture.post(CHAT, chat("auto", "hard")).send().await.unwrap()).await, "a");
    assert_eq!(response_backend(fixture.post(CHAT, chat("standard", "simple")).send().await.unwrap()).await, "a");

    let asked = seen.lock().unwrap();
    assert_eq!(asked.len(), 3);
    assert_eq!(asked[0]["model"], "d3-lite");
    assert_eq!(asked[0]["questions"]["economy"]["type"], "noul");
    assert_eq!(asked[0]["state"]["requested_output_tokens"], 100);
    assert!(asked[0]["state"].get("user").is_none());
    let forwarded = fixture.seen();
    assert_eq!(forwarded.len(), 4);
    simple["model"] = json!("economy-generator");
    assert_eq!(serde_json::from_slice::<Value>(&forwarded[0].body).unwrap(), simple);
    assert!(forwarded.iter().all(|call| call.headers.get("authorization").is_none()));
}

#[tokio::test]
async fn limits_and_classifier_failures_use_the_baseline_for_new_sessions() {
    let (fixture, classifier, seen) = fixture(AutoMode::Enforce).await;
    for text in ["out-of-range".into(), "slow".into(), "a".repeat(800)] {
        assert_eq!(response_backend(fixture.post(CHAT, chat("auto", &text)).send().await.unwrap()).await, "a");
    }
    let mut tools = chat("auto", "simple");
    tools["tools"] = json!([{"type":"function","function":{"name":"lookup"}}]);
    assert_eq!(fixture.post(CHAT, tools).send().await.unwrap().status(), 400);
    assert_eq!(fixture.post(CHAT, chat("auto", "simple")).header("x-apibond-backend", "server-b").send().await.unwrap().status(), 400);
    assert_eq!(seen.lock().unwrap().len(), 2);
    drop(classifier);
    assert_eq!(response_backend(fixture.post(CHAT, chat("auto", "simple")).send().await.unwrap()).await, "a");
    assert_eq!(fixture.seen().len(), 4);
}

#[tokio::test]
async fn shadow_classifies_and_off_skips_the_classifier() {
    for (mode, count) in [(AutoMode::Shadow, 1), (AutoMode::Off, 0)] {
        let (fixture, _classifier, seen) = fixture(mode).await;
        assert_eq!(response_backend(fixture.post(CHAT, chat("auto", "simple")).send().await.unwrap()).await, "a");
        assert_eq!(seen.lock().unwrap().len(), count);
    }
}

async fn direct_decision(request: Request) -> Response {
    assert_eq!(request.headers()["authorization"], "Bearer private-upstream-token");
    let status = if request.uri().path() == "/v1/systemone" { StatusCode::OK } else { StatusCode::UNPROCESSABLE_ENTITY };
    let bytes = to_bytes(request.into_body(), 1024).await.unwrap();
    (status, [("content-type", "application/json"), ("retry-after", "3")], bytes).into_response()
}

#[tokio::test]
async fn decision_endpoints_relay_native_json_with_inbound_and_upstream_authentication() {
    let upstream = serve(Router::new().route("/v1/systemone", post(direct_decision)).route("/v1/decisions", post(direct_decision))).await;
    let config_url = upstream.url.clone();
    let fixture = Fixture::build(
        move |config| {
            config.inbound_auth = apibond_config::InboundAuth::Keys { key_envs: vec!["INBOUND".into()] };
            config.decisions = Some(LmStudio { base_url: config_url, model: "d3-lite".into(), token_env: Some("CLASSIFIER".into()), timeout_ms: 1000, max_in_flight: 1, max_input_bytes: 512 });
        },
        [("INBOUND".into(), "client-token".into()), ("CLASSIFIER".into(), "private-upstream-token".into())].into(),
        1,
    )
    .await;

    let body = r#"{ "model":"d3-lite", "questions":{}, "state":"test" }"#;
    for (path, status) in [("/v1/systemone", 200), ("/v1/decisions", 422)] {
        let url = format!("{}{path}", fixture.url());
        let request = || fixture.client().post(&url).header("content-type", "application/json").body(body);
        assert_eq!(request().send().await.unwrap().status(), 401);
        let response = request().bearer_auth("client-token").send().await.unwrap();
        assert_eq!(response.status(), status);
        assert_eq!(response.headers()["retry-after"], "3");
        assert_eq!(response.text().await.unwrap(), body);
        assert_eq!(fixture.post(path, json!({"model":"other"})).bearer_auth("client-token").send().await.unwrap().status(), 404);
    }
    assert!(fixture.seen().is_empty());
}
