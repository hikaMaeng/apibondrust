mod support;

use apibond_config::Config;
use apibond_testkit::{serve::serve, stack::Stack};
use axum::{
    Extension, Json, Router,
    body::{Body, Bytes},
    extract::ConnectInfo,
    http::StatusCode,
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{collections::HashMap, net::SocketAddr, sync::Arc, time::Duration};
use tokio::sync::Notify;

#[tokio::test]
async fn voice_catalog_routing_stream_and_control_from_lan() {
    let cancelled = Arc::new(Notify::new());
    let speech = serve(
        Router::new()
            .route("/v1/audio/voices", get(|| async { Json(json!({"data":[{"id":"voice_1"}]})) }))
            .route(
                "/v1/audio/speech",
                post({
                    let cancelled = cancelled.clone();
                    move |Json(body): Json<Value>| async move {
                        assert_eq!(body["model"], "actual-tts");
                        assert_eq!(body["voice"], "voice_1");
                        let stream = async_stream::stream! {
                            yield Ok::<_, std::convert::Infallible>(Bytes::from_static(b"RIFF"));
                            cancelled.notified().await;
                            yield Ok(Bytes::from_static(b"stopped"));
                        };
                        ([("content-type", "audio/wav"), ("x-speech-id", "speech_1")], Body::from_stream(stream))
                    }
                }),
            )
            .route("/v1/audio/speech/speech_1", get(|| async { Json(json!({"status":"running"})) }))
            .route(
                "/v1/audio/speech/speech_1/cancel",
                post(move || async move {
                    cancelled.notify_one();
                    Json(json!({"stopping":true}))
                }),
            ),
    )
    .await;
    let transcription = serve(
        Router::new()
            .route(
                "/v1/audio/transcriptions",
                post(|body: Bytes| async move {
                    let text = std::str::from_utf8(&body).unwrap();
                    assert!(text.contains("name=\"model\"\r\n\r\nactual-asr\r\n"));
                    assert!(text.contains("sample audio"));
                    Json(json!({"text":"hello"}))
                }),
            )
            .fallback(|| async { StatusCode::NOT_FOUND }),
    )
    .await;
    let mut fixture = support::example();
    fixture["events"]["slots"] = json!(1);
    fixture["routing"]["default_models"]["speech"] = json!("voice-fast");
    fixture["backends"] = json!({
        "voice": {"base_url":format!("{}/v1",speech.url),"capacity":1,"apis":["speech"]},
        "voice-other": {"base_url":format!("{}/v1",transcription.url),"capacity":1,"apis":["speech"]},
        "asr": {"base_url":format!("{}/v1",transcription.url),"capacity":1,"apis":["transcriptions"]}
    });
    fixture["models"] = json!({
        "voice-fast":{"backends":[{"backend":"voice","model":"actual-tts"}]},
        "voice-other":{"backends":[{"backend":"voice-other","model":"other-tts"}]},
        "asr-local":{"backends":[{"backend":"asr","model":"actual-asr"}]}
    });
    let config: Config = serde_json::from_value(fixture).unwrap();
    let stack = Stack::start(config, HashMap::new(), 1).await;
    // Supply a LAN peer address without requiring a second network interface.
    let lan_peer = ConnectInfo(SocketAddr::from(([192, 0, 2, 10], 53981)));
    let lan_proxy = serve(apibond_gateway::router(stack.gateway.clone()).layer(Extension(lan_peer))).await;
    let url = |path: &str| format!("{}{path}", lan_proxy.url);
    let speech_request = |body: Value| stack.client.post(url("/v1/audio/speech")).header("content-type", "application/json").body(body.to_string());
    let models: Value = stack.client.get(url("/v1/models")).send().await.unwrap().json().await.unwrap();
    assert_eq!(models["data"][0]["apibond"]["apis"], json!(["transcriptions"]));
    assert_eq!(models["data"][1]["apibond"]["apis"], json!(["speech"]));
    let voices: Value = stack.client.get(url("/v1/audio/voices")).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(voices["data"][0]["id"], "voice_1");
    let wrong_model = speech_request(json!({"model":"asr-local","input":"x"})).send().await.unwrap();
    assert_eq!(wrong_model.status(), 400);

    // The only normal call slot and the voice backend's capacity are both occupied.
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut audio = speech_request(json!({"model":"voice-fast","input":"x","voice":"voice_1"})).send().await.unwrap();
        assert_eq!(audio.headers()["x-speech-id"], "speech_1");
        assert_eq!(audio.headers()["content-type"], "audio/wav");
        assert_eq!(audio.chunk().await.unwrap().unwrap(), "RIFF");
        let status: Value = stack.client.get(url("/v1/audio/speech/speech_1")).send().await.unwrap().json().await.unwrap();
        assert_eq!(status["status"], "running");
        let stop = stack.client.post(url("/v1/audio/speech/speech_1/cancel")).send().await.unwrap();
        assert_eq!(stop.status(), 200);
        assert_eq!(audio.bytes().await.unwrap(), "stopped");
    })
    .await
    .unwrap();

    let form = "--bond\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nasr-local\r\n--bond\r\nContent-Disposition: form-data; name=\"file\"; filename=\"test.wav\"\r\n\r\nsample audio\r\n--bond--\r\n";
    let transcript: Value = stack
        .client
        .post(url("/v1/audio/transcriptions"))
        .header("content-type", "multipart/form-data; boundary=bond")
        .body(form)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(transcript["text"], "hello");
}
