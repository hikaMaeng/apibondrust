mod support;

use apibond_config::Config;
use apibond_testkit::{serve::serve, stack::Stack};
use axum::{
    Json, Router,
    body::{Body, Bytes},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::collections::HashMap;

#[tokio::test]
async fn relays_images_and_routes_video_content_to_the_job_owner() {
    let media = serve(
        Router::new()
            .route(
                "/v1/images/generations",
                post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                    assert_eq!(headers["authorization"], "Bearer studio-key");
                    assert_eq!(body["model"], "studio-image");
                    Json(json!({"data":[{"b64_json":"cG5n"}]}))
                }),
            )
            .route(
                "/v1/videos",
                post(|headers: HeaderMap, body: Bytes| async move {
                    assert_eq!(headers["authorization"], "Bearer studio-key");
                    if headers["content-type"] == "application/json" {
                        let body: Value = serde_json::from_slice(&body).unwrap();
                        assert_eq!(body["model"], "studio-video");
                    } else {
                        let form = std::str::from_utf8(&body).unwrap();
                        assert!(form.contains("name=\"model\"\r\n\r\nstudio-video\r\n"));
                        assert!(form.contains("name=\"prompt\"\r\n\r\nclouds\r\n"));
                    }
                    (StatusCode::ACCEPTED, Json(json!({"id":"video_test","status":"queued"})))
                }),
            )
            .route("/v1/videos/video_test", get(|| async { Json(json!({"id":"video_test","status":"completed"})) }))
            .route(
                "/v1/videos/video_test/content",
                get(|headers: HeaderMap| async move {
                    assert_eq!(headers["range"], "bytes=0-3");
                    let body = Body::from_stream(futures_util::stream::iter([Ok::<_, std::convert::Infallible>(Bytes::from_static(&[0, 0])), Ok(Bytes::from_static(&[0, 8]))]));
                    (StatusCode::PARTIAL_CONTENT, [("content-type", "video/mp4"), ("content-range", "bytes 0-3/32")], body)
                }),
            ),
    )
    .await;
    let other = serve(Router::new().fallback(|| async { StatusCode::IM_A_TEAPOT })).await;
    let mut fixture = support::example();
    fixture["backends"] = json!({
        "media":{"base_url":format!("{}/v1", media.url), "apis":["images","videos"], "auth":{"scheme":"bearer","env":"STUDIO_MEDIA_KEY"}},
        "other-video":{"base_url":format!("{}/v1", other.url), "apis":["videos"]}
    });
    fixture["models"] = json!({
        "image-local":{"backends":[{"backend":"media","model":"studio-image","capabilities":["image_output"]}]},
        "video-local":{"backends":[{"backend":"media","model":"studio-video"}]},
        "video-other":{"backends":[{"backend":"other-video","model":"other-video"}]}
    });
    fixture["routing"]["default_models"] = json!({"videos":"video-other"});
    let stack = Stack::start(serde_json::from_value::<Config>(fixture).unwrap(), HashMap::from([("STUDIO_MEDIA_KEY".into(), "studio-key".into())]), 1).await;
    let image = stack.post("/v1/images/generations", json!({"model":"image-local","prompt":"clouds"})).send().await.unwrap().error_for_status().unwrap();
    assert_eq!(image.json::<Value>().await.unwrap()["data"][0]["b64_json"], "cG5n");
    let create = stack.post("/v1/videos", json!({"model":"video-local","prompt":"clouds"})).send().await.unwrap();
    assert_eq!(create.status(), StatusCode::ACCEPTED);
    assert_eq!(create.json::<Value>().await.unwrap()["id"], "video_test");
    let form = "--media\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nvideo-local\r\n--media\r\nContent-Disposition: form-data; name=\"prompt\"\r\n\r\nclouds\r\n--media--\r\n";
    let multipart = stack.client.post(format!("{}/v1/videos", stack.proxy.url)).header("content-type", "multipart/form-data; boundary=media").body(form).send().await.unwrap();
    assert_eq!(multipart.status(), StatusCode::ACCEPTED);
    assert_eq!(multipart.json::<Value>().await.unwrap()["id"], "video_test");

    let video = format!("{}/v1/videos/video_test", stack.proxy.url);
    let status = stack.client.get(&video).send().await.unwrap().error_for_status().unwrap();
    assert_eq!(status.json::<Value>().await.unwrap()["status"], "completed");
    let download = stack.client.get(format!("{video}/content")).header("range", "bytes=0-3").send().await.unwrap();
    assert_eq!(download.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(download.headers()["content-type"], "video/mp4");
    assert_eq!(download.headers()["content-range"], "bytes 0-3/32");
    assert_eq!(download.bytes().await.unwrap(), &[0, 0, 0, 8][..]);
}
