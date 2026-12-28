use super::*;
use apibond_wire::PartHead;
use futures_util::StreamExt;
use std::time::Duration;

const PARTS: [&[u8]; 3] = [br#"{"model":"public","messages":["#, br#"{"role":"user","content":"hello"}"#, br#"],"stream":true}"#];
const EXPECTED: &[u8] = br#"{"model":"actual-model","messages":[{"role":"user","content":"hello"}],"stream":true}"#;

fn fixture(id: &str, budget: usize) -> (Arc<PartStore>, CallHead, Instant) {
    let root = std::env::temp_dir().join(format!("apibond-upload-{id}-{}", std::process::id()));
    let store = PartStore::with_budget(root, Duration::from_secs(60), budget);
    let head = serde_json::from_value(serde_json::json!({
        "method": "POST", "path_query": "/v1/chat/completions", "api": "openai",
        "observe": false, "raw": false, "scope": "00".repeat(32), "alias": "public",
        "session": "test", "explicit": "backend", "files": [], "untracked_state": false,
        "model_span": [9, 17], "body": {"kind": "streaming", "id": id, "count": 3, "len": PARTS.concat().len()},
        "deadline_ms": 5000
    }))
    .unwrap();
    (Arc::new(store), head, Instant::now() + Duration::from_secs(5))
}

async fn put(store: &PartStore, id: &str, index: u32) -> bool {
    let head = PartHead { series: id.into(), index, count: 3, total: PARTS.concat().len() as u64 };
    store.put(&head, &Bytes::from_static(PARTS[index as usize])).await.unwrap()
}

#[test]
fn stateless_chat_can_start_early_with_or_without_an_explicit_backend() {
    let (_, mut head, _) = fixture("route", 4096);
    validate(&head).unwrap();
    head.capabilities.push(Capability::ImageInput);
    validate(&head).unwrap();
    head.raw = true;
    assert_eq!(validate(&head).unwrap_err().status, 400);
    head.raw = false;
    head.explicit = None;
    validate(&head).unwrap();
    head.explicit = Some(String::new());
    assert!(validate(&head).is_err());
    head.explicit = None;
    head.session = None;
    assert!(validate(&head).is_err());
}

#[tokio::test]
async fn prefix_is_readable_before_the_rest_and_out_of_order_parts_are_not_reordered_on_wire() {
    let (store, head, deadline) = fixture("ordered", 4096);
    let prepare = prepare(store.clone(), &head, "actual-model", deadline, None);
    tokio::pin!(prepare);
    assert!(futures_util::poll!(&mut prepare).is_pending());
    assert!(!put(&store, "ordered", 0).await);
    let (body, total, progress) = prepare.await.unwrap();
    assert_eq!(total, EXPECTED.len() as u64);
    let mut stream = axum::body::Body::new(body).into_data_stream();
    let mut data = Vec::new();
    while !data.ends_with(b"[") {
        data.extend_from_slice(&stream.next().await.unwrap().unwrap());
    }
    assert_eq!(data, br#"{"model":"actual-model","messages":["#);
    assert!(!progress.sent());
    assert!(!put(&store, "ordered", 0).await);
    assert!(!put(&store, "ordered", 2).await);
    assert!(futures_util::poll!(stream.next()).is_pending());
    assert!(put(&store, "ordered", 1).await);
    while let Some(frame) = stream.next().await {
        data.extend_from_slice(&frame.unwrap());
    }
    assert_eq!(data, EXPECTED);
    assert!(progress.sent());
    assert_eq!(store.stats().streaming_series, 1);
    assert_eq!(store.stats().memory_series, 1);
    assert!(!put(&store, "ordered", 1).await);
    assert_eq!(store.reserved_bytes(), 0);
}

#[tokio::test]
async fn an_abort_after_the_prefix_stops_the_upload_and_releases_the_reservation() {
    let (store, head, deadline) = fixture("abort", 4096);
    put(&store, "abort", 0).await;
    let (body, _, progress) = prepare(store.clone(), &head, "public", deadline, None).await.unwrap();
    let mut stream = axum::body::Body::new(body).into_data_stream();
    assert_eq!(stream.next().await.unwrap().unwrap(), PARTS[0]);
    assert!(futures_util::poll!(stream.next()).is_pending());
    store.put(&PartHead::abort("abort".into()), &Bytes::new()).await.unwrap();
    assert!(stream.next().await.unwrap().is_err());
    drop(stream);
    assert!(!put(&store, "abort", 1).await);
    assert!(!progress.sent());
    assert_eq!(store.stats().streaming_series, 0);
    assert_eq!(store.reserved_bytes(), 0);
}

#[tokio::test]
async fn verified_upload_can_be_routed_late_without_rereading_the_series() {
    let (store, head, deadline) = fixture("late", 4096);
    for i in 0..3 {
        put(&store, "late", i).await;
    }
    let series = store.wait("late", 3, PARTS.concat().len() as u64, deadline).await.unwrap();
    let (body, total, progress) = prepare(store.clone(), &head, "actual-model", deadline, Some(series)).await.unwrap();
    let data = axum::body::to_bytes(axum::body::Body::new(body), total as usize).await.unwrap();
    assert_eq!(data, EXPECTED);
    assert!(progress.sent());
    assert_eq!(store.stats().memory_series, 1);
    assert_eq!(store.stats().streaming_series, 0);
    assert_eq!(store.reserved_bytes(), 0);
}

#[tokio::test]
async fn spill_or_shared_workers_require_a_complete_body_before_upload() {
    for (id, budget) in [("shared", 0), ("spill", 1)] {
        let (store, head, deadline) = fixture(id, budget);
        let _pin = store.pin(id);
        put(&store, id, 0).await;
        put(&store, id, 1).await;
        let prepare = prepare(store.clone(), &head, "actual-model", deadline, None);
        tokio::pin!(prepare);
        assert!(tokio::time::timeout(Duration::from_millis(25), &mut prepare).await.is_err());
        assert!(put(&store, id, 2).await);
        let (body, total, progress) = prepare.await.unwrap();
        assert!(!progress.sent());
        let data = axum::body::to_bytes(axum::body::Body::new(body), total as usize).await.unwrap();
        assert_eq!(data, EXPECTED);
        assert!(progress.sent());
        assert_eq!(store.stats().file_series, 1);
        assert_eq!(store.stats().streaming_series, 0);
        store.remove(id).await;
    }
}
