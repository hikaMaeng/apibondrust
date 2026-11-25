//! Inbound authentication at the gateway, credential replacement at the
//! worker, and ownership per credential scope (the original
//! `actual_binary_authentication_scope_and_upstream_credential_replacement`,
//! run in process with the secrets given through an environment map).

mod support;

use apibond_config::{AuthScheme, BackendAuth, InboundAuth};
use serde_json::{Value, json};
use std::collections::HashMap;
use support::Fixture;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn authentication_scope_and_upstream_credential_replacement() {
    let env: HashMap<String, String> =
        [("APIBOND_TEST_FRONT", "front-key"), ("APIBOND_TEST_OTHER", "other-key"), ("APIBOND_TEST_BACK", "backend-key")].into_iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
    let f = Fixture::build(
        |config| {
            config.inbound_auth = InboundAuth::Keys { key_envs: vec!["APIBOND_TEST_FRONT".into(), "APIBOND_TEST_OTHER".into()] };
            for b in config.backends.values_mut() {
                b.auth = BackendAuth { scheme: AuthScheme::Auto, env: Some("APIBOND_TEST_BACK".into()) };
            }
        },
        env,
        1,
    )
    .await;
    let base = f.url().to_owned();
    let auth_request =
        |credential: &str| f.client().post(format!("{base}/v1/chat/completions")).header("content-type", "application/json").header("authorization", credential).body(r#"{"model":"bonded-model"}"#);
    for scheme in ["Bearer", "bearer", "BEARER"] {
        let response = auth_request(&format!("{scheme} front-key")).send().await.unwrap();
        assert_eq!(response.status(), 200, "scheme {scheme}");
        response.bytes().await.unwrap();
    }
    for credential in ["Bearer Front-key", "bearer wrong-key", "Bearer", "Bearerfront-key", "Basic front-key"] {
        let response = auth_request(credential).send().await.unwrap();
        assert_eq!(response.status(), 401, "invalid credential {credential}");
    }
    assert_eq!(auth_request("Bearer front-key").header("authorization", "bearer front-key").send().await.unwrap().status(), 401);
    assert_eq!(auth_request("Bearer front-key").header("x-api-key", "front-key").send().await.unwrap().status(), 401);
    let make = |path: &str| f.client().post(format!("{base}{path}")).header("content-type", "application/json").body(r#"{"model":"bonded-model"}"#);
    assert_eq!(make("/v1/messages").send().await.unwrap().status(), 401);
    let response = make("/v1/messages").header("x-api-key", "front-key").send().await.unwrap();
    assert_eq!(response.status(), 200);
    response.bytes().await.unwrap();
    let seen = f.seen().pop().unwrap();
    assert_eq!(seen.headers["x-api-key"], "backend-key");
    assert!(!seen.headers.contains_key("authorization"));
    let response = make("/v1/responses").header("authorization", "Bearer front-key").send().await.unwrap();
    assert_eq!(response.status(), 200);
    let id: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    let seen = f.seen().pop().unwrap();
    assert_eq!(seen.headers["authorization"], "Bearer backend-key");
    assert!(!seen.headers.contains_key("x-api-key"));
    let response = f
        .client()
        .post(format!("{base}/v1/responses"))
        .header("authorization", "Bearer other-key")
        .header("content-type", "application/json")
        .body(json!({"model":"bonded-model","previous_response_id":id["id"]}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 409, "another credential's state is unknown");
}
