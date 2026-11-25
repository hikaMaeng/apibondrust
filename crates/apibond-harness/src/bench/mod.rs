//! The original benchmark (`examples/bench.rs`), run against two targets on
//! the same fake upstream process: the original apibond binary, and
//! apibondrust (ruvent-server + apibond-worker + apibond-gateway).
//!
//! Load shape, as the original: JSON bodies of 1 KiB, 1 MiB and 16 MiB in
//! modes match / rewrite / raw at concurrency 1 and 64 (256 samples per
//! cell, 64 for 16 MiB; three warm-up rounds; direct and proxied batches
//! alternate), then SSE (50 events paced 2 ms) at concurrency 1 (10 rounds)
//! and 64 (one round). The statistics code is the original's.

use crate::configs::{self, TOKEN, TOKEN_ENV};
use crate::procs::{self, Proc};
use bytes::Bytes;
use futures_util::{StreamExt, future::join_all};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Sample {
    headers: f64,
    first: f64,
    total: f64,
    gaps: Vec<f64>,
    transit: Vec<f64>,
    producer_gaps: Vec<f64>,
    ok: bool,
}

async fn request(client: &reqwest::Client, url: &str, body: Bytes, raw: bool) -> Sample {
    let start = Instant::now();
    let mut req = client.post(url).header("content-type", "application/json").body(body);
    if raw {
        req = req.header("x-apibond-model", "raw").header("x-apibond-raw", "true");
    }
    let Ok(response) = req.send().await else { return Sample::default() };
    let ok = response.status().is_success();
    let is_sse = response.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|v| v.starts_with("text/event-stream"));
    let headers = start.elapsed().as_secs_f64() * 1000.0;
    let mut stream = response.bytes_stream();
    let mut first = None;
    let mut last = None;
    let mut gaps = Vec::new();
    let mut pending = Vec::new();
    let mut transit = Vec::new();
    let mut producer_gaps = Vec::new();
    let mut previous_sent = None;
    while let Some(chunk) = stream.next().await {
        let Ok(chunk) = chunk else { return Sample::default() };
        let now = Instant::now();
        if is_sse {
            pending.extend_from_slice(&chunk);
            while let Some(end) = pending.iter().position(|b| *b == b'\n') {
                let line = pending.drain(..=end).collect::<Vec<_>>();
                if let Some(payload) = line.strip_prefix(b"data: ")
                    && let Ok(value) = serde_json::from_slice::<Value>(payload)
                    && let Some(sent) = value["sent_us"].as_u64()
                {
                    let received = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros() as u64).unwrap_or(0);
                    transit.push(received.saturating_sub(sent) as f64 / 1000.0);
                    if let Some(previous) = previous_sent {
                        producer_gaps.push(sent.saturating_sub(previous) as f64 / 1000.0);
                    }
                    previous_sent = Some(sent);
                }
            }
        }
        first.get_or_insert(now);
        if let Some(previous) = last {
            gaps.push(now.duration_since(previous).as_secs_f64() * 1000.0);
        }
        last = Some(now);
    }
    Sample { headers, first: first.unwrap_or_else(Instant::now).duration_since(start).as_secs_f64() * 1000.0, total: start.elapsed().as_secs_f64() * 1000.0, gaps, transit, producer_gaps, ok }
}

fn percentiles(mut numbers: Vec<f64>) -> Value {
    if numbers.is_empty() {
        return Value::Null;
    }
    numbers.sort_by(f64::total_cmp);
    let p = |q: f64| numbers[((numbers.len() - 1) as f64 * q).round() as usize];
    json!({"p50":p(0.5),"p95":p(0.95),"p99":p(0.99)})
}

fn statistics(samples: &[Sample], elapsed: f64) -> Value {
    json!({
        "samples": samples.len(),
        "errors": samples.iter().filter(|s| !s.ok).count(),
        "response_headers_ms": percentiles(samples.iter().filter(|s| s.ok).map(|s| s.headers).collect()),
        "first_byte_ms": percentiles(samples.iter().filter(|s| s.ok).map(|s| s.first).collect()),
        "total_ms": percentiles(samples.iter().filter(|s| s.ok).map(|s| s.total).collect()),
        "inter_chunk_ms": percentiles(samples.iter().flat_map(|s| s.gaps.iter().copied()).collect()),
        "producer_inter_chunk_ms": percentiles(samples.iter().flat_map(|s| s.producer_gaps.iter().copied()).collect()),
        "emission_to_receive_ms": percentiles(samples.iter().flat_map(|s| s.transit.iter().copied()).collect()),
        "batch_requests_per_sec": samples.iter().filter(|s| s.ok).count() as f64 / elapsed
    })
}

pub struct Targets {
    pub original: PathBuf,
    pub server: PathBuf,
    pub gateway: PathBuf,
    pub worker: PathBuf,
}

struct Running {
    procs: Vec<Proc>,
    base: String,
}

fn bench_backends(upstream: &str) -> (Value, Value) {
    (
        json!({ "server-a": { "base_url": format!("{upstream}/v1"), "apis": ["openai", "anthropic", "responses"], "capacity": 256, "cooldown_ms": 3000, "auth": { "scheme": "none" } } }),
        json!({"match":{"backends":[{"backend":"server-a","model":"match"}]},"rewrite":{"backends":[{"backend":"server-a","model":"actual"}]},"raw":{"allow_raw":true,"backends":[{"backend":"server-a","model":"actual"}]}}),
    )
}

async fn start_original(binary: &Path, upstream: &str, work: &Path) -> (Running, Value) {
    let listen = format!("127.0.0.1:{}", procs::free_port());
    let (backends, models) = bench_backends(upstream);
    let config = json!({
        "schema_version": 1, "listen": listen, "inbound_auth": {"mode":"none"}, "runtime": {"worker_threads": 8},
        "limits": {"max_open_requests":1024,"max_json_bytes":67108864u64,"buffered_json_budget_bytes":3221225472u64,"max_upload_bytes":536870912u64},
        "backends": backends, "models": models
    });
    let path = work.join("original.json");
    configs::write(&path, &config);
    let proc = procs::start("apibond", binary, &["--config", path.to_str().expect("utf-8")], &[], &work.join("original.log"));
    assert!(procs::wait_port(&listen, Duration::from_secs(20)).await, "original apibond did not listen");
    (Running { procs: vec![proc], base: format!("http://{listen}") }, json!({ "apibond": config }))
}

async fn start_rust(t: &Targets, upstream: &str, work: &Path) -> (Running, Value) {
    let server_listen = format!("127.0.0.1:{}", procs::free_port());
    let gateway_listen = format!("127.0.0.1:{}", procs::free_port());
    let dir = work.join("server");
    std::fs::create_dir_all(&dir).expect("server dir");
    let server_config = configs::event_server(&server_listen, &dir);
    let server_path = dir.join("server.json");
    configs::write(&server_path, &server_config);
    let server = procs::start("ruvent-server", &t.server, &[server_path.to_str().expect("utf-8")], &[], &dir.join("server.log"));
    assert!(procs::wait_port(&server_listen, Duration::from_secs(20)).await, "ruvent-server did not listen");
    let (backends, models) = bench_backends(upstream);
    let config = configs::apibond(&gateway_listen, std::slice::from_ref(&server_listen), backends, models, &work.join("parts"), 8);
    let path = work.join("apibond.json");
    configs::write(&path, &config);
    let env = [(TOKEN_ENV, TOKEN)];
    let worker = procs::start("apibond-worker", &t.worker, &["--config", path.to_str().expect("utf-8")], &env, &work.join("worker.log"));
    let gateway = procs::start("apibond-gateway", &t.gateway, &["--config", path.to_str().expect("utf-8")], &env, &work.join("gateway.log"));
    assert!(procs::wait_port(&gateway_listen, Duration::from_secs(20)).await, "gateway did not listen");
    let client = reqwest::Client::builder().no_proxy().build().expect("client");
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(30) {
        if client.get(format!("http://{gateway_listen}/status")).send().await.is_ok_and(|r| r.status() == 200) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    (Running { procs: vec![server, worker, gateway], base: format!("http://{gateway_listen}") }, json!({ "event_server": server_config, "apibond": config }))
}

async fn measure(name: &str, target: &Running, upstream: &str, quick: bool) -> Vec<Value> {
    let client = reqwest::Client::builder().no_proxy().pool_max_idle_per_host(256).build().expect("client");
    let pids: Vec<u32> = target.procs.iter().map(Proc::pid).collect();
    let mut results = Vec::new();
    let sizes: Vec<usize> = if quick { vec![1024] } else { vec![1024, 1024 * 1024, 16 * 1024 * 1024] };
    for size in sizes {
        for mode in ["match", "rewrite", "raw"] {
            let model = if mode == "raw" { "actual" } else { mode };
            let body = Bytes::from(format!("{{\"model\":\"{model}\",\"data\":\"{}\"}}", "A".repeat(size)));
            for concurrency in [1usize, 64] {
                let direct = format!("{upstream}/v1/chat/completions");
                let bonded = format!("{}/v1/chat/completions", target.base);
                for _ in 0..3 {
                    join_all((0..concurrency).map(|_| request(&client, &direct, body.clone(), false))).await;
                    join_all((0..concurrency).map(|_| request(&client, &bonded, body.clone(), mode == "raw"))).await;
                }
                let count = if size >= 16 * 1024 * 1024 { 64 } else { 256 };
                let (mut d, mut p, mut dt, mut pt) = (Vec::new(), Vec::new(), 0.0, 0.0);
                for batch in 0..(count / concurrency) {
                    for proxy_first in [batch % 2 == 0, batch % 2 != 0] {
                        let (url, raw) = if proxy_first { (&bonded, mode == "raw") } else { (&direct, false) };
                        let start = Instant::now();
                        let samples = join_all((0..concurrency).map(|_| request(&client, url, body.clone(), raw))).await;
                        let elapsed = start.elapsed().as_secs_f64();
                        if proxy_first {
                            p.extend(samples);
                            pt += elapsed;
                        } else {
                            d.extend(samples);
                            dt += elapsed;
                        }
                    }
                }
                let row = json!({"target":name,"kind":"json","payload_data_bytes":size,"mode":mode,"concurrency":concurrency,"direct":statistics(&d,dt),"proxy":statistics(&p,pt),"proxy_processes":procs::process_memory(&pids)});
                println!("{row}");
                results.push(row);
            }
        }
    }
    let body = Bytes::from_static(br#"{"model":"match","stream":true}"#);
    let direct = format!("{upstream}/v1/chat/completions?stream=1");
    let bonded = format!("{}/v1/chat/completions?stream=1", target.base);
    for concurrency in [1usize, 64] {
        let (mut d, mut p, mut dt, mut pt) = (Vec::new(), Vec::new(), 0.0, 0.0);
        for _ in 0..if concurrency == 1 { 10 } else { 1 } {
            let t = Instant::now();
            d.extend(join_all((0..concurrency).map(|_| request(&client, &direct, body.clone(), false))).await);
            dt += t.elapsed().as_secs_f64();
            let t = Instant::now();
            p.extend(join_all((0..concurrency).map(|_| request(&client, &bonded, body.clone(), false))).await);
            pt += t.elapsed().as_secs_f64();
        }
        let row = json!({"target":name,"kind":"sse","concurrency":concurrency,"producer_chunks":50,"producer_delay_ms":2,"direct":statistics(&d,dt),"proxy":statistics(&p,pt),"proxy_processes":procs::process_memory(&pids)});
        println!("{row}");
        results.push(row);
    }
    results
}

pub async fn run(targets: Targets, work: PathBuf, quick: bool) -> Value {
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).expect("work dir");
    let upstream_address = format!("127.0.0.1:{}", procs::free_port());
    let me = std::env::current_exe().expect("current exe");
    let _upstream = procs::start("bench-upstream", &me, &["bench-upstream", &upstream_address], &[], &work.join("upstream.log"));
    assert!(procs::wait_port(&upstream_address, Duration::from_secs(20)).await, "bench upstream did not listen");
    let upstream = format!("http://{upstream_address}");
    let binaries = json!({
        "apibond (original)": { "path": targets.original.to_string_lossy(), "sha256": procs::sha256(&targets.original) },
        "ruvent-server": { "path": targets.server.to_string_lossy(), "sha256": procs::sha256(&targets.server) },
        "apibond-gateway": { "path": targets.gateway.to_string_lossy(), "sha256": procs::sha256(&targets.gateway) },
        "apibond-worker": { "path": targets.worker.to_string_lossy(), "sha256": procs::sha256(&targets.worker) },
        "harness": { "path": me.to_string_lossy(), "sha256": procs::sha256(&me) },
    });
    let mut rows = Vec::new();
    let original_dir = work.join("original");
    std::fs::create_dir_all(&original_dir).expect("dir");
    let (original, original_config) = start_original(&targets.original, &upstream, &original_dir).await;
    rows.extend(measure("original", &original, &upstream, quick).await);
    drop(original);
    let rust_dir = work.join("apibondrust");
    std::fs::create_dir_all(&rust_dir).expect("dir");
    let (rust, rust_config) = start_rust(&targets, &upstream, &rust_dir).await;
    rows.extend(measure("apibondrust", &rust, &upstream, quick).await);
    drop(rust);
    json!({
        "fixture": true,
        "platform": std::env::consts::OS,
        "architecture": std::env::consts::ARCH,
        "host_logical_cores": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0),
        "harness_worker_threads": 8,
        "binaries": binaries,
        "configuration": { "original": original_config, "apibondrust": rust_config },
        "results": rows
    })
}

fn cell(v: &Value, key: &str, q: &str) -> String {
    v[key][q].as_f64().map(|x| format!("{x:.3}")).unwrap_or_else(|| "-".into())
}

pub fn markdown(report: &Value, stamp: &str) -> String {
    let rows = report["results"].as_array().cloned().unwrap_or_default();
    let find = |target: &str, kind: &str, size: Option<u64>, mode: Option<&str>, conc: u64| {
        rows.iter()
            .find(|r| r["target"] == target && r["kind"] == kind && size.is_none_or(|s| r["payload_data_bytes"] == s) && mode.is_none_or(|m| r["mode"] == m) && r["concurrency"] == conc)
            .cloned()
            .unwrap_or(Value::Null)
    };
    let mut out = format!(
        "# apibond 원본 대 apibondrust 전송 측정\n\n{stamp}, Asia/Seoul. {} / {} / 논리 코어 {}. 클라이언트(하네스), 가짜 상위 서버, 대상 프로그램이 모두 별도 프로세스다. 추론이 아니라 HTTP 전송을 잰다. 부하 형태와 통계 코드는 원본 `examples/bench.rs`와 같다([원본 보고서](../../../../apibond/tests/reports/performance/20261111_154000.md)).\n\n",
        report["platform"].as_str().unwrap_or(""),
        report["architecture"].as_str().unwrap_or(""),
        report["host_logical_cores"]
    );
    out.push_str("* original: `apibond.exe` 한 프로세스, 작업 스레드 8.\n* apibondrust: `ruvent-server`(저널 있음, `durability: scheduled`) + `apibond-worker`(스레드 8) + `apibond-gateway`(스레드 8), 이벤트 서버 1대. 요청은 착수용 이벤트(영속 채널), 결과는 응답 채널 이벤트, 8 MiB를 넘는 본문은 4 MiB 조각 시리즈(영속 채널)로 간다.\n* 각 행의 `direct`는 같은 실행 안에서 프록시 배치와 번갈아 잰 상위 서버 직접 호출이다. 두 대상은 따로 실행했으므로 direct 값도 따로 적는다.\n\n");
    out.push_str("## JSON 본문 (응답 헤더까지가 아니라 마지막 바이트까지: `total_ms`)\n\n| 본문 | 모드 | 동시 | 원본 direct p50 | 원본 p50 | 원본 p99 | 원본 처리량 req/s | rust direct p50 | rust p50 | rust p99 | rust 처리량 req/s | 오류(원본/rust) |\n|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|\n");
    for size in [1024u64, 1024 * 1024, 16 * 1024 * 1024] {
        for mode in ["match", "rewrite", "raw"] {
            for conc in [1u64, 64] {
                let o = find("original", "json", Some(size), Some(mode), conc);
                let r = find("apibondrust", "json", Some(size), Some(mode), conc);
                if o.is_null() && r.is_null() {
                    continue;
                }
                out.push_str(&format!(
                    "| {} KiB | {mode} | {conc} | {} | {} | {} | {:.1} | {} | {} | {} | {:.1} | {}/{} |\n",
                    size / 1024,
                    cell(&o["direct"], "total_ms", "p50"),
                    cell(&o["proxy"], "total_ms", "p50"),
                    cell(&o["proxy"], "total_ms", "p99"),
                    o["proxy"]["batch_requests_per_sec"].as_f64().unwrap_or(0.0),
                    cell(&r["direct"], "total_ms", "p50"),
                    cell(&r["proxy"], "total_ms", "p50"),
                    cell(&r["proxy"], "total_ms", "p99"),
                    r["proxy"]["batch_requests_per_sec"].as_f64().unwrap_or(0.0),
                    o["proxy"]["errors"],
                    r["proxy"]["errors"],
                ));
            }
        }
    }
    out.push_str("\n## SSE (50 이벤트, 생산 간격 2 ms 요청)\n\n| 동시 | 대상 | 첫 바이트 p50 ms | 수신 간격 p99 ms | 생산→수신 p50 ms | 생산→수신 p99 ms | 전체 p50 ms | 오류 |\n|---:|---|---:|---:|---:|---:|---:|---:|\n");
    for conc in [1u64, 64] {
        for target in ["original", "apibondrust"] {
            let v = find(target, "sse", None, None, conc);
            out.push_str(&format!(
                "| {conc} | {target} | {} | {} | {} | {} | {} | {} |\n",
                cell(&v["proxy"], "first_byte_ms", "p50"),
                cell(&v["proxy"], "inter_chunk_ms", "p99"),
                cell(&v["proxy"], "emission_to_receive_ms", "p50"),
                cell(&v["proxy"], "emission_to_receive_ms", "p99"),
                cell(&v["proxy"], "total_ms", "p50"),
                v["proxy"]["errors"]
            ));
        }
    }
    out.push_str("\n수치는 모두 같은 이름의 `.json` 원자료(`results[]`)에서 옮겼다. 사분위 차이는 기술 통계이며 신뢰구간이 아니다. 원본 보고서의 혼합 부하(4 × 60 MiB 이미지 + SSE)와 느린 클라이언트 행은 이번 비교에 넣지 않았다.\n");
    out
}

pub fn write_report(dir: &Path, stamp: &str, report: &Value) {
    std::fs::create_dir_all(dir).expect("report dir");
    std::fs::write(dir.join(format!("{stamp}-compare.json")), serde_json::to_vec_pretty(report).expect("json")).expect("write json");
    std::fs::write(dir.join(format!("{stamp}-compare.md")), markdown(report, stamp)).expect("write md");
}
