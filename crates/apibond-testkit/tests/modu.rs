use apibond_testkit::{serve::serve, stack::Stack};
use axum::{Json, Router, http::HeaderMap, routing::post};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn modu_requires_its_own_header_and_isolates_other_backends() {
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let upstream = serve(
        Router::new()
            .route(
                "/cluster/v1/chat/completions",
                post(move |headers: HeaderMap, Json(body): Json<Value>| async move {
                    seen.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(headers["x-modu-token"], TOKEN);
                    assert_eq!(headers.get_all("x-modu-token").iter().count(), 1);
                    assert!(!headers.contains_key("authorization") && !headers.contains_key("x-apibond-modu-proof"));
                    Json(body)
                }),
            )
            .route(
                "/v1/chat/completions",
                post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                    assert!(!headers.contains_key("x-modu-token") && !headers.contains_key("x-apibond-modu-proof"));
                    Json(body)
                }),
            ),
    )
    .await;
    let config = serde_json::from_value(json!({
        "schema_version":1, "listen":"127.0.0.1:0", "inbound_auth":{"mode":"none"},
        "backends":{
            "modu":{"base_url":format!("{}/cluster/v1",upstream.url),"apis":["openai"],"auth":{"scheme":"modu_token","env":"TEST_MODU"}},
            "other":{"base_url":format!("{}/v1",upstream.url),"apis":["openai"]}
        },
        "models":{
            "public":{"backends":[{"backend":"modu","model":"adot"}]},
            "ordinary":{"backends":[{"backend":"other","model":"native"}]}
        }
    }))
    .unwrap();
    let stack = Stack::start(config, [("TEST_MODU".into(), TOKEN.into())].into(), 1).await;
    let path = "/v1/chat/completions";
    let send = || stack.post(path, json!({"model":"public","messages":[{"role":"user","content":"test"}],"request_id":"abc"}));
    for request in
        [send(), send().bearer_auth(TOKEN), send().header("x-modu-token", "wrong"), send().header("x-apibond-modu-proof", TOKEN), send().header("x-modu-token", TOKEN).header("X-Modu-Token", TOKEN)]
    {
        assert_eq!(request.send().await.unwrap().status(), 401);
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let ok = send().header("X-Modu-Token", TOKEN).send().await.unwrap().error_for_status().unwrap();
    assert_eq!(ok.json::<Value>().await.unwrap(), json!({"model":"adot","messages":[{"role":"user","content":"test"}],"request_id":"abc"}));
    let explicit = stack.post(path, json!({"model":"public","max_tokens":47})).header("x-modu-token", TOKEN).send().await.unwrap();
    assert_eq!(explicit.json::<Value>().await.unwrap(), json!({"model":"adot","max_tokens":47}));
    for token in [None, Some(TOKEN)] {
        let mut request = stack.post(path, json!({"model":"ordinary"}));
        if let Some(token) = token {
            request = request.header("x-modu-token", token);
        }
        assert_eq!(request.send().await.unwrap().json::<Value>().await.unwrap(), json!({"model":"native"}));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}
