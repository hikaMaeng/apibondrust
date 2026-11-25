use super::*;

#[test]
fn probe_split_and_late_id() {
    let json = format!("{{\"output\":\"{}\",\"id\":\"resp_late\"}}", "x".repeat(8 * 1024 * 1024));
    let mut p = IdProbe::new(false);
    let mut found = None;
    for chunk in json.as_bytes().chunks(137) {
        found = found.or_else(|| p.feed(chunk));
    }
    assert_eq!(found.as_deref(), Some("resp_late"));
    assert!(p.retained_bytes() < 32768);
    let sse = b": hi\r\nevent: response.created\r\ndata: {\"type\":\"response.created\",\r\ndata: \"response\":{\"id\":\"resp_abc\"}}\r\n\r\n";
    for size in 1..sse.len() {
        let mut p = IdProbe::new(true);
        let found = sse.chunks(size).find_map(|c| p.feed(c));
        assert_eq!(found.as_deref(), Some("resp_abc"));
    }
}
