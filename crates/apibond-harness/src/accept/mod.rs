//! Acceptance with real processes: `ruvent-server`, `apibond-worker` and
//! `apibond-gateway` binaries over real TCP, clients over real HTTP, fake
//! inference servers in this process (so their calls can be counted).
//!
//! Each scenario records the criterion it judges (quoted from the task),
//! what was observed, and whether it held. Nothing is computed into the
//! report that was not observed here.

use crate::configs::{self, TOKEN, TOKEN_ENV};
use crate::procs::{self, Proc};
use apibond_testkit::mock::Mock;
use apibond_testkit::serve::{Server, serve_on};
use futures_util::future::join_all;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub struct Bins {
    pub server: PathBuf,
    pub gateway: PathBuf,
    pub worker: PathBuf,
}

struct World {
    bins: Bins,
    work: PathBuf,
    client: reqwest::Client,
    a: Mock,
    b: Mock,
    a_port: u16,
    b_port: u16,
    servers: Vec<(String, Option<Proc>)>,
    gateway: Option<Proc>,
    worker: Option<Proc>,
    gateway_url: String,
    gateway_listen: String,
    mock_a: Option<Server>,
    _mock_b: Server,
    config: PathBuf,
}

fn backends(a: u16, b: u16) -> Value {
    let apis = json!(["openai", "anthropic", "responses", "embeddings"]);
    json!({
        "server-a": { "base_url": format!("http://127.0.0.1:{a}/v1"), "apis": apis, "capacity": 64, "cooldown_ms": 1000, "auth": { "scheme": "none" } },
        "server-b": { "base_url": format!("http://127.0.0.1:{b}/v1"), "apis": apis, "capacity": 64, "cooldown_ms": 1000, "auth": { "scheme": "none" } }
    })
}

fn models() -> Value {
    json!({ "bonded-model": { "backends": [ { "backend": "server-a", "model": "actual-model" }, { "backend": "server-b", "model": "actual-model" } ] } })
}

async fn mock_on(mock: &Mock, port: u16) -> Server {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.expect("mock port");
    serve_on(listener, mock.router())
}

impl World {
    fn start_server(&mut self, index: usize) {
        let (address, proc) = &mut self.servers[index];
        let dir = self.work.join(format!("server{index}"));
        std::fs::create_dir_all(&dir).expect("server dir");
        let config = dir.join("server.json");
        configs::write(&config, &configs::event_server(address, &dir));
        let log = dir.join("server.log");
        *proc = Some(procs::start_interruptible(&format!("ruvent-server-{index}"), &self.bins.server, config.to_str().expect("utf-8 path"), &log));
    }

    fn write_apibond(&self, servers: &[String]) {
        configs::write(&self.config, &configs::apibond(&self.gateway_listen, servers, backends(self.a_port, self.b_port), models(), &self.work.join("parts"), 4));
    }

    fn start_worker(&mut self) {
        let log = self.work.join("worker.log");
        self.worker = Some(procs::start("apibond-worker", &self.bins.worker, &["--config", self.config.to_str().expect("utf-8")], &[(TOKEN_ENV, TOKEN), ("RUST_LOG", "apibond_worker=info")], &log));
    }

    fn start_gateway(&mut self) {
        let log = self.work.join("gateway.log");
        self.gateway = Some(procs::start("apibond-gateway", &self.bins.gateway, &["--config", self.config.to_str().expect("utf-8")], &[(TOKEN_ENV, TOKEN)], &log));
    }

    /// Waits until a status call goes round trip (gateway, event servers and worker all up).
    async fn ready(&self) -> bool {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(30) {
            if let Ok(response) = self.client.get(format!("{}/status", self.gateway_url)).timeout(Duration::from_secs(2)).send().await
                && response.status() == 200
            {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    fn post(&self, path: &str, body: Value) -> reqwest::RequestBuilder {
        self.client.post(format!("{}{path}", self.gateway_url)).header("content-type", "application/json").body(body.to_string())
    }

    /// When each backend execution of `tag` arrived, in ms after `since`.
    fn tagged_at(&self, tag: &str, since: Instant) -> Vec<u64> {
        let needle = format!("\"tag\":\"{tag}\"");
        let mut at: Vec<u64> = [&self.a, &self.b]
            .iter()
            .flat_map(|m| {
                m.seen.lock().expect("seen").iter().filter(|s| String::from_utf8_lossy(&s.body).contains(&needle)).map(|s| s.at.saturating_duration_since(since).as_millis() as u64).collect::<Vec<_>>()
            })
            .collect();
        at.sort_unstable();
        at
    }

    fn tagged(&self, tag: &str) -> usize {
        let needle = format!("\"tag\":\"{tag}\"");
        let count = |m: &Mock| m.seen.lock().expect("seen").iter().filter(|s| String::from_utf8_lossy(&s.body).contains(&needle)).count();
        count(&self.a) + count(&self.b)
    }

    async fn status(&self) -> Value {
        match self.client.get(format!("{}/status", self.gateway_url)).send().await {
            Ok(r) => serde_json::from_str(&r.text().await.unwrap_or_default()).unwrap_or(Value::Null),
            Err(_) => Value::Null,
        }
    }
}

fn record(name: &str, criterion: &str, observed: Value, pass: bool) -> Value {
    println!("[{}] {name}: {observed}", if pass { "PASS" } else { "FAIL" });
    json!({ "scenario": name, "criterion": criterion, "observed": observed, "pass": pass })
}

pub async fn run(bins: Bins, work: PathBuf) -> Value {
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).expect("work dir");
    let (a_port, b_port, s1, s2, gw) = (procs::free_port(), procs::free_port(), procs::free_port(), procs::free_port(), procs::free_port());
    let a = Mock::new("a");
    let b = Mock::new("b");
    let mock_a = mock_on(&a, a_port).await;
    let mock_b = mock_on(&b, b_port).await;
    let client = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).pool_max_idle_per_host(256).build().expect("client");
    let binaries = json!({
        "ruvent-server": { "path": bins.server.to_string_lossy(), "sha256": procs::sha256(&bins.server) },
        "apibond-gateway": { "path": bins.gateway.to_string_lossy(), "sha256": procs::sha256(&bins.gateway) },
        "apibond-worker": { "path": bins.worker.to_string_lossy(), "sha256": procs::sha256(&bins.worker) },
    });
    let config = work.join("apibond.json");
    let mut w = World {
        bins,
        work: work.clone(),
        client,
        a,
        b,
        a_port,
        b_port,
        servers: vec![(format!("127.0.0.1:{s1}"), None), (format!("127.0.0.1:{s2}"), None)],
        gateway: None,
        worker: None,
        gateway_url: format!("http://127.0.0.1:{gw}"),
        gateway_listen: format!("127.0.0.1:{gw}"),
        mock_a: Some(mock_a),
        _mock_b: mock_b,
        config,
    };
    let mut results = Vec::new();
    w.start_server(0);
    assert!(procs::wait_port(&w.servers[0].0, Duration::from_secs(15)).await, "event server 1 did not listen");
    w.write_apibond(&[w.servers[0].0.clone()]);
    w.start_worker();
    w.start_gateway();
    assert!(w.ready().await, "the stack did not become ready");
    let configs_used = json!({ "event_server": configs::event_server(&w.servers[0].0, &work.join("server0")), "apibond": serde_json::from_slice::<Value>(&std::fs::read(&w.config).unwrap_or_default()).unwrap_or(Value::Null) });

    results.push(normal(&w).await);
    results.push(streaming(&w).await);
    results.push(sessions(&w).await);
    results.push(backend_down(&mut w).await);
    results.push(worker_restart(&mut w).await);
    results.push(server_restart(&mut w).await);
    results.push(two_servers(&mut w).await);

    let passed = results.iter().filter(|r| r["pass"] == true).count();
    json!({ "binaries": binaries, "configuration": configs_used, "scenarios": results, "passed": passed, "total": 7 })
}

async fn normal(w: &World) -> Value {
    let mut rows = Vec::new();
    let mut pass = true;
    for path in ["/v1/chat/completions", "/v1/messages", "/v1/responses", "/v1/embeddings"] {
        let response = w.post(path, json!({"model":"bonded-model","input":"x","messages":[]})).send().await;
        let (status, backend, body) = match response {
            Ok(r) => {
                let status = r.status().as_u16();
                let backend = r.headers().get("x-apibond-backend").and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
                (status, backend, r.text().await.unwrap_or_default())
            }
            Err(e) => (0, String::new(), e.to_string()),
        };
        pass &= status == 200 && !backend.is_empty();
        rows.push(json!({ "path": path, "status": status, "x-apibond-backend": backend, "body": body }));
    }
    record("정상 요청", "실제 TCP와 HTTP로 정상 요청 (Chat·Messages·Responses·Embeddings)", json!(rows), pass)
}

async fn streaming(w: &World) -> Value {
    let started = Instant::now();
    let response = w.post("/v1/chat/completions", json!({"model":"bonded-model","stream":true,"events":500})).send().await;
    let (status, text) = match response {
        Ok(r) => (r.status().as_u16(), r.text().await.unwrap_or_default()),
        Err(e) => (0, e.to_string()),
    };
    let indices: Vec<u64> = text.lines().filter_map(|l| l.strip_prefix("data: {\"index\":")).filter_map(|rest| rest.trim_end_matches('}').parse().ok()).collect();
    let in_order = indices == (0..500).collect::<Vec<_>>();
    let framed = text.starts_with("data: {\"text\":\"first\"}\n\n") && text.ends_with("data: [DONE]\n\n");
    record(
        "스트리밍 순서",
        "스트리밍 순서",
        json!({ "status": status, "events_received": indices.len(), "events_sent": 500, "in_order": in_order, "first_and_done_framing": framed, "elapsed_ms": started.elapsed().as_millis() as u64 }),
        status == 200 && in_order && framed,
    )
}

async fn sessions(w: &World) -> Value {
    let mut consistent = true;
    let mut owners = std::collections::BTreeMap::new();
    for session in 0..20 {
        for _ in 0..3 {
            let Ok(r) = w.post("/v1/chat/completions", json!({"model":"bonded-model"})).header("x-session-id", format!("pin-{session}")).send().await else {
                consistent = false;
                continue;
            };
            let backend = r.headers().get("x-apibond-backend").and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
            let _ = r.bytes().await;
            let previous = owners.entry(session).or_insert_with(|| backend.clone());
            consistent &= *previous == backend;
        }
    }
    let distinct: std::collections::BTreeSet<_> = owners.values().cloned().collect();
    let first = w.post("/v1/chat/completions", json!({"model":"bonded-model"})).send().await.ok();
    let (issued, issued_backend) = match first {
        Some(r) => (
            r.headers().get("x-apibond-session-id").and_then(|v| v.to_str().ok()).unwrap_or("").to_owned(),
            r.headers().get("x-apibond-backend").and_then(|v| v.to_str().ok()).unwrap_or("").to_owned(),
        ),
        None => (String::new(), String::new()),
    };
    let mut reuse_same = !issued.is_empty();
    for _ in 0..5 {
        if let Ok(r) = w.post("/v1/chat/completions", json!({"model":"bonded-model"})).header("x-apibond-session-id", &issued).send().await {
            reuse_same &= r.headers().get("x-apibond-backend").and_then(|v| v.to_str().ok()) == Some(issued_backend.as_str());
        }
    }
    record(
        "세션 고정",
        "세션 고정",
        json!({ "sessions": 20, "requests_per_session": 3, "every_session_kept_its_backend": consistent, "backends_used": distinct, "issued_session_id": issued, "issued_session_reused_5x_same_backend": reuse_same }),
        consistent && distinct.len() == 2 && reuse_same,
    )
}

async fn backend_down(w: &mut World) -> Value {
    let pin =
        w.post("/v1/chat/completions", json!({"model":"bonded-model"})).header("x-session-id", "down").header("x-apibond-backend", "server-a").send().await.map(|r| r.status().as_u16()).unwrap_or(0);
    let b_before = w.b.calls();
    w.mock_a.take();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let (status, body) = match w.post("/v1/chat/completions", json!({"model":"bonded-model"})).header("x-session-id", "down").send().await {
        Ok(r) => (r.status().as_u16(), r.text().await.unwrap_or_default()),
        Err(e) => (0, e.to_string()),
    };
    let replayed_elsewhere = w.b.calls() != b_before;
    let next = w.post("/v1/chat/completions", json!({"model":"bonded-model"})).header("x-session-id", "down").send().await;
    let (next_status, next_backend) = match next {
        Ok(r) => (r.status().as_u16(), r.headers().get("x-apibond-backend").and_then(|v| v.to_str().ok()).unwrap_or("").to_owned()),
        Err(_) => (0, String::new()),
    };
    w.mock_a = Some(mock_on(&w.a, w.a_port).await);
    tokio::time::sleep(Duration::from_millis(1100)).await; // the backend's cooldown_ms
    let envelope: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    record(
        "백엔드 다운 시 502",
        "백엔드 다운 시 502",
        json!({ "pinned_first": pin, "status_while_down": status, "envelope": envelope, "replayed_on_other_backend": replayed_elsewhere, "next_request_status": next_status, "next_request_backend": next_backend }),
        pin == 200 && status == 502 && envelope["error"]["code"] == 502 && !replayed_elsewhere && next_status == 200 && next_backend == "server-b",
    )
}

async fn server_restart(w: &mut World) -> Value {
    const N: usize = 20;
    // Lost dispatches may never arrive. Bound only this probe, including reads
    // after the HTTP head, and allow both 20 s stop and startup windows.
    const OBSERVATION: Duration = Duration::from_secs(45);
    let calls = (0..N)
        .map(|i| {
            let request = w.post("/v1/chat/completions", json!({"model":"bonded-model","delay_ms":2500,"tag":format!("restart-{i}")})).header("x-session-id", format!("r{i}")).timeout(OBSERVATION);
            async move {
                let reply = request.send().await?;
                let status = reply.status().as_u16();
                reply.bytes().await.map(|_| status)
            }
        })
        .collect::<Vec<_>>();
    let started = Instant::now();
    let in_flight = tokio::spawn(join_all(calls));
    let request = w.post("/v1/chat/completions", json!({"model":"bonded-model","stream":true,"events":1500,"tag":"restart-stream"})).timeout(OBSERVATION);
    let stream = tokio::spawn(async move {
        let response = request.send().await?;
        let status = response.status().as_u16();
        Ok::<_, reqwest::Error>((status, response.text().await))
    });
    tokio::time::sleep(Duration::from_millis(800)).await;
    let (address, proc) = &mut w.servers[0];
    let address = address.clone();
    let exit = proc.as_mut().and_then(|p| p.interrupt(Duration::from_secs(20)));
    let down_at = started.elapsed().as_millis() as u64;
    w.start_server(0);
    let listening = procs::wait_port(&address, Duration::from_secs(20)).await;
    let up_at = started.elapsed().as_millis() as u64;
    let replies = in_flight.await.expect("restart probe");
    let answered_200 = replies.iter().filter(|reply| matches!(reply, Ok(200))).count();
    let timeouts = replies.iter().filter(|reply| reply.as_ref().is_err_and(reqwest::Error::is_timeout)).count();
    let executions: Vec<usize> = (0..N).map(|i| w.tagged(&format!("restart-{i}"))).collect();
    let total_executions: usize = executions.iter().sum();
    let stream_outcome = match stream.await {
        Ok(Ok((status, Ok(text)))) => {
            let received = text.lines().filter(|l| l.starts_with("data: {\"index\"")).count();
            let complete = received == 1500 && text.ends_with("data: [DONE]\n\n");
            json!({ "status": status, "body": if complete { "complete" } else { "incomplete" }, "events_received": received })
        }
        Ok(Ok((status, Err(e)))) => json!({ "status": status, "body": format!("cut: {e}"), "timeout": e.is_timeout() }),
        Ok(Err(e)) => json!({ "error": e.to_string(), "timeout": e.is_timeout() }),
        Err(e) => json!({ "error": e.to_string() }),
    };
    // Observation: a new request right after the restart. A graceful stop sends
    // `Bye{draining}`; the SDK producer reconnects with its ordinary back-off
    // (plan v4.7 S20, ceiling 1 s), so with one server new registrations wait
    // at most that long. (Under v4.6 the ceiling after `draining` was 30 s.)
    let fresh_started = Instant::now();
    let fresh = w.post("/v1/chat/completions", json!({"model":"bonded-model"})).timeout(OBSERVATION).send().await.map(|r| r.status().as_u16()).unwrap_or(0);
    let fresh_ms = fresh_started.elapsed().as_millis() as u64;
    let fresh_since_up = started.elapsed().as_millis() as u64 - up_at;
    record(
        "이벤트 서버 정상 재시작",
        // The result is a dispatch on the request's channel now: keeping it
        // across an event-server restart is the worker's business, not the event
        // server's (user decision, plan v4.8). What the server still owes: a graceful
        // restart keeps the claims, so nothing runs twice. Results are observed.
        "요청 진행 중 이벤트 서버 정상 재시작: 종료 코드 0, 재실행 0. 결과 수는 관찰(결과 보존은 워커의 일, 계획 v4.8)",
        json!({
            "in_flight_calls": N,
            "observation_seconds": OBSERVATION.as_secs(),
            "in_flight_timeouts": timeouts,
            "server_exit_code": exit,
            "server_stopped_at_ms": down_at,
            "server_listening_again": listening,
            "server_up_at_ms": up_at,
            "answered_200 (observation)": answered_200,
            "results_lost (observation)": N - answered_200,
            "backend_executions": total_executions,
            "re_executions": total_executions.saturating_sub(N),
            "per_call_executions": executions,
            "streaming_call_across_restart (observation)": stream_outcome,
            "stream_backend_executions": w.tagged("restart-stream"),
            "new_request_after_restart (observation)": { "status": fresh, "latency_ms": fresh_ms, "sent_ms_after_server_up": fresh_since_up - fresh_ms },
        }),
        exit == Some(0) && listening && executions.iter().all(|&count| count == 1),
    )
}

async fn worker_restart(w: &mut World) -> Value {
    let started = Instant::now();
    let in_flight = tokio::spawn(w.post("/v1/chat/completions", json!({"model":"bonded-model","delay_ms":3000,"tag":"worker-crash"})).send());
    tokio::time::sleep(Duration::from_millis(1000)).await;
    if let Some(worker) = w.worker.as_mut() {
        worker.kill();
    }
    let killed_at = started.elapsed().as_millis() as u64;
    w.start_worker();
    let reply = in_flight.await;
    let (status, answered_at) = match reply {
        Ok(Ok(r)) => {
            let status = r.status().as_u16();
            let _ = r.bytes().await;
            (status, started.elapsed().as_millis() as u64)
        }
        _ => (0, 0),
    };
    let executions = w.tagged("worker-crash");
    let executions_at = w.tagged_at("worker-crash", started);
    let mut after = Vec::new();
    for i in 0..10 {
        let status = w.post("/v1/chat/completions", json!({"model":"bonded-model"})).header("x-session-id", format!("after-{i}")).send().await.map(|r| r.status().as_u16()).unwrap_or(0);
        after.push(status);
    }
    let after_ok = after.iter().all(|s| *s == 200);
    record(
        "워커 재시작",
        "워커 재시작",
        json!({
            "worker_killed_at_ms": killed_at,
            "backend_execution_arrivals_ms": executions_at,
            "in_flight_call_status": status,
            "in_flight_answered_at_ms": answered_at,
            "in_flight_backend_executions (at-least-once: the crashed run's event is reassigned after the reconnect grace)": executions,
            "requests_after_restart": after,
        }),
        status == 200 && after_ok,
    )
}

async fn two_servers(w: &mut World) -> Value {
    w.start_server(1);
    let second = w.servers[1].0.clone();
    let listening = procs::wait_port(&second, Duration::from_secs(15)).await;
    if let Some(g) = w.gateway.as_mut() {
        g.kill();
    }
    if let Some(k) = w.worker.as_mut() {
        k.kill();
    }
    let servers: Vec<String> = w.servers.iter().map(|(a, _)| a.clone()).collect();
    w.write_apibond(&servers);
    w.start_worker();
    w.start_gateway();
    let ready = w.ready().await;
    let replies = join_all((0..100).map(|i| w.post("/v1/chat/completions", json!({"model":"bonded-model","n":i})).header("x-session-id", format!("two-{}", i % 7)).send())).await;
    let ok = replies.iter().filter(|r| r.as_ref().is_ok_and(|r| r.status() == 200)).count();
    let status = w.status().await;
    let per_server = status["events"]["calls_per_server"].clone();
    let both = per_server.as_object().is_some_and(|m| m.len() == 2 && m.values().all(|v| v.as_u64().unwrap_or(0) > 0));
    let exit = w.servers[1].1.as_mut().and_then(|p| p.interrupt(Duration::from_secs(20)));
    let mut after = 0;
    for i in 0..50 {
        if w.post("/v1/chat/completions", json!({"model":"bonded-model","n":i})).send().await.is_ok_and(|r| r.status() == 200) {
            after += 1;
        }
    }
    record(
        "이벤트 서버 2대",
        "이벤트 서버 2대 (게이트웨이와 워커는 서버 목록 공급자로 여러 이벤트 서버에 붙는다)",
        json!({ "second_server_listening": listening, "stack_ready_on_two_servers": ready, "concurrent_calls": 100, "answered_200": ok, "calls_per_server": per_server, "second_server_exit_code_after_ctrl_c": exit, "calls_after_second_server_stopped": 50, "answered_200_after": after }),
        listening && ready && ok == 100 && both && after == 50,
    )
}

pub fn markdown(report: &Value, stamp: &str) -> String {
    let mut out = format!(
        "# apibondrust 실제 프로세스 인수 기록\n\n{stamp}, Asia/Seoul. `ruvent-server` + `apibond-worker` + `apibond-gateway` 바이너리를 각각 프로세스로 띄우고 실제 TCP와 HTTP로 시험했다. 가짜 추론 서버 둘(`server-a`, `server-b`)은 하네스 프로세스 안에 있다(호출 수를 세기 위해).\n\n"
    );
    out.push_str("## 실행한 바이너리\n\n| 바이너리 | SHA-256 |\n| --- | --- |\n");
    if let Some(map) = report["binaries"].as_object() {
        for (name, value) in map {
            out.push_str(&format!("| `{name}` | `{}` |\n", value["sha256"].as_str().unwrap_or("")));
        }
    }
    out.push_str(&format!("\n## 결과: {}/{} 통과\n\n| 시나리오 | 판정 기준(과제 원문) | 결과 |\n| --- | --- | --- |\n", report["passed"], report["total"]));
    for s in report["scenarios"].as_array().into_iter().flatten() {
        out.push_str(&format!("| {} | {} | {} |\n", s["scenario"].as_str().unwrap_or(""), s["criterion"].as_str().unwrap_or(""), if s["pass"] == true { "통과" } else { "실패" }));
    }
    out.push_str("\n## 관측값\n\n");
    for s in report["scenarios"].as_array().into_iter().flatten() {
        out.push_str(&format!("### {}\n\n```json\n{}\n```\n\n", s["scenario"].as_str().unwrap_or(""), serde_json::to_string_pretty(&s["observed"]).unwrap_or_default()));
    }
    out.push_str("원자료와 설정: 같은 이름의 `.json`.\n");
    out
}

pub fn write_report(dir: &Path, stamp: &str, report: &Value) {
    std::fs::create_dir_all(dir).expect("report dir");
    std::fs::write(dir.join(format!("{stamp}.json")), serde_json::to_vec_pretty(report).expect("json")).expect("write json");
    std::fs::write(dir.join(format!("{stamp}.md")), markdown(report, stamp)).expect("write md");
}
