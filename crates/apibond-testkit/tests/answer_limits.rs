//! What the gateway measures on an answer (`answer` module): the event side
//! sets no deadline and drops nothing, so the gateway bounds the gap between
//! answer parts (`events.answer_idle_ms`) and how far a client may fall
//! behind (`events.fragment_backlog`). Either way the client sees a cut
//! body, never a silently short one.

use apibond_config::Config;
use apibond_testkit::serve::{Server, serve};
use apibond_testkit::stack::Stack;
use axum::{
    Router,
    body::{Body, Bytes, to_bytes},
    extract::Request,
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::Duration;

/// `{"chunks": n, "gap_ms": g, "size": s}`: an event stream of `n` chunks of `s` bytes, `g` ms apart.
async fn upstream(request: Request) -> Response {
    let body = to_bytes(request.into_body(), 4096).await.unwrap();
    let input: Value = serde_json::from_slice(&body).unwrap();
    let (chunks, gap, size) = (input["chunks"].as_u64().unwrap(), input["gap_ms"].as_u64().unwrap(), input["size"].as_u64().unwrap_or(16) as usize);
    let output = async_stream::stream! {
        for n in 0..chunks {
            if n > 0 && gap > 0 {
                tokio::time::sleep(Duration::from_millis(gap)).await;
            }
            let mut line = format!("data: {n} ").into_bytes();
            line.resize(size.max(line.len() + 2) - 2, b'x');
            line.extend_from_slice(b"\n\n");
            yield Ok::<_, std::io::Error>(Bytes::from(line));
        }
    };
    ([("content-type", "text/event-stream")], Body::from_stream(output)).into_response()
}

struct Fixture {
    stack: Stack,
    _upstream: Server,
}

impl Fixture {
    async fn new(events: Value) -> Self {
        let upstream = serve(Router::new().route("/v1/chat/completions", post(upstream))).await;
        let mut config: Value = serde_json::from_str(include_str!("../../../apibond.example.json")).unwrap();
        for (key, value) in events.as_object().unwrap() {
            config["events"][key] = value.clone();
        }
        for backend in config["backends"].as_object_mut().unwrap().values_mut() {
            backend["base_url"] = json!(format!("{}/v1", upstream.url));
        }
        let config: Config = serde_json::from_value(config).unwrap();
        let stack = Stack::start(config, HashMap::new(), 1).await;
        Self { stack, _upstream: upstream }
    }

    async fn call(&self, chunks: u64, gap_ms: u64, size: u64) -> reqwest::Response {
        let body = json!({"model": "bonded-model", "stream": true, "chunks": chunks, "gap_ms": gap_ms, "size": size});
        let response = self.stack.post("/v1/chat/completions", body).send().await.unwrap();
        assert_eq!(response.status(), 200);
        response
    }
}

/// The idle limit is a gap, not a total: a stream that keeps moving outlives
/// it; one that goes quiet past it is cut with an error.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_answer_idle_limit_is_a_gap_not_a_total() {
    let f = Fixture::new(json!({"answer_idle_ms": 400})).await;
    let moving = f.call(8, 150, 16).await.bytes().await.expect("a stream with progress every 150 ms is not cut by a 400 ms idle limit");
    assert_eq!(String::from_utf8_lossy(&moving).matches("data: ").count(), 8, "1.05 s in total, past the idle limit, and whole");
    let quiet = f.call(2, 1500, 16).await.bytes().await;
    assert!(quiet.is_err(), "a 1.5 s gap past the 400 ms idle limit cuts the body: {quiet:?}");
    f.stack.wait_idle().await;
}

/// With the default configuration an answer whose head came and whose body
/// then goes quiet is not cut: the 2026-11-28 PDFit OCR calls got their 200
/// head and were cut at 300 s by the old default.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_quiet_answer_is_not_cut_by_default() {
    let f = Fixture::new(json!({})).await;
    let body = f.call(2, 1500, 16).await.bytes().await.expect("no idle limit by default: a 1.5 s quiet gap after the head is not cut");
    assert_eq!(String::from_utf8_lossy(&body).matches("data: ").count(), 2);
    f.stack.wait_idle().await;
}

/// A client that stops reading falls behind; past `fragment_backlog`
/// fragments the gateway cuts the response with an error instead of holding
/// the answer without bound.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_client_that_falls_behind_the_backlog_is_cut_not_shortened() {
    let f = Fixture::new(json!({"fragment_backlog": 2, "answer_idle_ms": null})).await;
    // 24 MiB in 64 KiB chunks: far more than the sockets between gateway and client hold.
    let response = f.call(384, 0, 64 * 1024).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let body = response.bytes().await;
    assert!(body.is_err(), "the client fell behind: the body ends with an error, not short and clean (got {:?} bytes)", body.as_ref().map(Bytes::len).ok());
    f.stack.wait_idle().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reassembles_body_and_terminal_events_delivered_before_the_head() {
    use apibond_gateway::answer::{self, CancelGuard, Extra, Limits};
    use apibond_wire::names::{FRAGMENT, OUTCOME};
    use apibond_wire::{Fragment, Outcome, ResponseHead, answer_packet};
    use ruvent::Envelope;

    let f = Fixture::new(json!({"call_deadline_ms": 1500})).await;
    let gw = &f.stack.gateway;
    let answer = answer::open(&gw.fanout).await.unwrap();
    let channel = answer.channel;
    let guard = CancelGuard::new(gw.producer.clone(), channel, None);
    let permit = gw.requests.clone().acquire_owned().await.unwrap();
    let result = tokio::spawn(answer::answer(answer, guard, permit, Extra { issued_session: None }, Limits::of(&gw.config.events)));
    let head = ResponseHead { status: 200, backend: "server-a".into() };
    let pieces = [
        (OUTCOME, Outcome::End { fragments: 3 }.encode()),
        (FRAGMENT, Fragment::body(2, b"second")),
        (FRAGMENT, Fragment::head(0, &head, &Vec::new())),
        (FRAGMENT, Fragment::body(2, b"second")),
        (FRAGMENT, Fragment::body(1, b"first ")),
    ];
    for (event_type, payload) in pieces {
        gw.producer.send(Envelope::dispatch(channel, event_type, answer_packet([1; 16], payload))).await.unwrap();
    }
    let response = result.await.unwrap().unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(to_bytes(response.into_body(), 1024).await.unwrap(), "first second");
    f.stack.wait_idle().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn never_combines_fragments_from_overlapping_worker_runs() {
    use apibond_gateway::answer::{self, CancelGuard, Extra, Limits};
    use apibond_wire::names::FRAGMENT;
    use apibond_wire::{Fragment, ResponseHead, answer_packet};
    use ruvent::Envelope;

    let f = Fixture::new(json!({"call_deadline_ms": 1500})).await;
    let gw = &f.stack.gateway;
    let answer = answer::open(&gw.fanout).await.unwrap();
    let channel = answer.channel;
    let guard = CancelGuard::new(gw.producer.clone(), channel, None);
    let permit = gw.requests.clone().acquire_owned().await.unwrap();
    let result = tokio::spawn(answer::answer(answer, guard, permit, Extra { issued_session: None }, Limits::of(&gw.config.events)));
    let head = ResponseHead { status: 200, backend: "server-a".into() };
    gw.producer.send(Envelope::dispatch(channel, FRAGMENT, answer_packet([1; 16], Fragment::head(0, &head, &Vec::new())))).await.unwrap();
    let response = result.await.unwrap().unwrap();
    gw.producer.send(Envelope::dispatch(channel, FRAGMENT, answer_packet([2; 16], Fragment::body(1, b"wrong run")))).await.unwrap();
    assert!(to_bytes(response.into_body(), 1024).await.is_err());
    f.stack.wait_idle().await;
}
