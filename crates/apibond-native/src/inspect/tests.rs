use super::*;
use crate::rewrite::body_segments;

#[test]
fn escaped_duplicate_rejected() {
    assert!(inspect(&Bytes::from_static(br#"{"model":"a","model":"b"}"#), false).is_err());
    assert_eq!(inspect(&Bytes::from_static(br#"{"model":"a-b"}"#), false).unwrap().model.as_deref(), Some("a-b"));
}

#[test]
fn preserves_payload_and_ignores_metadata() {
    let b = Bytes::from_static(br#"{ "model" : "alias", "metadata":{"file_id":"fake"}, "messages":[{"content":[{"type":"file","file":{"file_id":"real"}}]}], "unknown":1.2300 }"#);
    let m = inspect(&b, false).unwrap();
    assert_eq!(m.files, vec!["real"]);
    let result = body_segments(b.clone(), m.model_span, "actual").concat();
    assert_eq!(result, String::from_utf8(b.to_vec()).unwrap().replace("\"alias\"", "\"actual\"").as_bytes());
}

#[test]
fn embeddings_never_read_state_fields() {
    let b = Bytes::from_static(br#"{"model":"e","input":["a"],"previous_response_id":17,"conversation":"c"}"#);
    let m = inspect_embeddings(&b, false).unwrap();
    assert_eq!(m.model.as_deref(), Some("e"));
    assert!(m.previous.is_none() && !m.untracked_state);
}
