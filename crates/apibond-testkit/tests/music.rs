mod support;

use apibond_testkit::{serve::serve, stack::Stack};
use axum::{
    Json, Router,
    http::{StatusCode, Uri},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::collections::HashMap;

#[tokio::test]
async fn music_sessions_keep_native_options_and_route_audio_by_owner() {
    let ace = serve(
        Router::new()
            .route(
                "/api/sessions",
                post(|Json(body): Json<Value>| async move {
                    if body["caption"] == "jazz" {
                        assert_eq!(body, json!({"caption":"jazz","lyrics":"rain","streaming":true}));
                    } else {
                        assert_eq!(body, json!({"caption":"pop","duration":23,"max_duration":31,"seed":7}));
                    }
                    Json(json!({"id":"song_1","status":"running"}))
                }),
            )
            .route("/api/sessions/song_1", get(|| async { Json(json!({"status":"complete"})) }))
            .route("/api/sessions/song_1/stop", post(|| async { Json(json!({"status":"stopped"})) }))
            .route(
                "/api/sessions/song_1/events",
                get(|uri: Uri| async move {
                    assert_eq!(uri.query(), Some("since=3"));
                    Json(json!({"events":[{"seq":4,"event":"audio","start":0,"end":1}]}))
                }),
            )
            .route(
                "/api/sessions/song_1/pcm",
                get(|uri: Uri| async move {
                    assert_eq!(uri.query(), Some("start=0&end=1"));
                    vec![0u8; 8]
                }),
            )
            .route("/api/sessions/song_1/flac", get(|| async { ([("content-type", "audio/flac")], vec![1u8; 280000]) }))
            .route("/api/sessions/song_1/mp3", get(|| async { "mp3" })),
    )
    .await;
    let mut fixture = support::example();
    fixture["inbound_auth"] = json!({"mode":"keys","key_envs":["FIRST","SECOND"]});
    fixture["backends"] = json!({"ace":{"base_url":format!("{}/api",ace.url),"apis":["music"]}});
    fixture["models"] = json!({"music-local":{"backends":[{"backend":"ace","model":"flash","capabilities":["audio_output"]}]}});
    let stack = Stack::start(serde_json::from_value(fixture).unwrap(), HashMap::from([("FIRST".into(), "alice".into()), ("SECOND".into(), "bob".into())]), 1).await;
    let path = "/v1/music/generations";
    let job = format!("{}{path}/song_1", stack.proxy.url);
    let get = |suffix: &str| stack.client.get(format!("{job}{suffix}")).bearer_auth("alice");
    for request in [json!({"model":"music-local","prompt":"jazz","lyrics":"rain","streaming":true}), json!({"model":"music-local","caption":"pop","duration":23,"max_duration":31,"seed":7})] {
        let res = stack.post(path, request).bearer_auth("alice").send().await.unwrap().error_for_status().unwrap();
        assert_eq!(res.json::<Value>().await.unwrap()["id"], "song_1");
    }
    assert_eq!(get("").send().await.unwrap().json::<Value>().await.unwrap()["status"], "complete");
    assert_eq!(get("/events?since=3").send().await.unwrap().json::<Value>().await.unwrap()["events"][0]["seq"], 4);
    assert_eq!(get("/stream?end=1&start=0").send().await.unwrap().bytes().await.unwrap().len(), 8);
    let song = get("/content").send().await.unwrap();
    assert_eq!(song.headers()["content-type"], "audio/flac");
    assert_eq!(song.bytes().await.unwrap().len(), 280000);
    assert_eq!(get("/content?format=mp3").send().await.unwrap().text().await.unwrap(), "mp3");
    assert_eq!(stack.client.get(&job).bearer_auth("bob").header("x-apibond-model", "music-local").send().await.unwrap().status(), StatusCode::NOT_FOUND);
    for suffix in ["/stream?start=0&end=0", "/content?format=../../settings", "/events?since=2&since=3", "/shutdown"] {
        assert!(get(suffix).send().await.unwrap().status().is_client_error());
    }
    for bad in [json!({"prompt":"a","caption":"b"}), json!({"prompt":"a","batch":2}), json!({})] {
        let mut body = bad;
        body["model"] = json!("music-local");
        assert_eq!(stack.post(path, body).bearer_auth("alice").send().await.unwrap().status(), StatusCode::BAD_REQUEST);
    }
    let cancel = stack.client.post(format!("{job}/cancel")).bearer_auth("alice").send().await.unwrap();
    assert_eq!(cancel.json::<Value>().await.unwrap()["status"], "stopped");
    stack.wait_idle().await;
}
