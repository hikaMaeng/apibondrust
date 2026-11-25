use super::*;
use serde::Deserialize;

#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Head {
    a: u32,
    b: String,
}

#[test]
fn round_trip_keeps_body_bytes_and_non_utf8_header_values() {
    let headers: Headers = vec![("x-one".into(), b"v1".to_vec()), ("x-bin".into(), vec![0xff, 0x00, b'a'])];
    let body = b"\x00\x01raw \xf0\x9f\x98\x80 body".to_vec();
    let payload = Bytes::from(encode(&Head { a: 7, b: "h".into() }, &headers, &body));
    let (head, decoded, rest): (Head, Headers, Bytes) = decode(&payload).unwrap();
    assert_eq!(head, Head { a: 7, b: "h".into() });
    assert_eq!(decoded, headers);
    assert_eq!(&rest[..], &body[..]);
}

#[test]
fn truncated_frames_are_rejected() {
    let payload = encode(&Head { a: 1, b: String::new() }, &vec![("n".into(), b"v".to_vec())], b"body");
    for cut in 0..payload.len() - 4 {
        let short = Bytes::copy_from_slice(&payload[..cut]);
        assert!(decode::<Head>(&short).is_err(), "cut at {cut}");
    }
}
