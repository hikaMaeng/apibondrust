use super::*;
use apibond_config::{Api, ProcessEnv};
use std::time::Instant;

fn config() -> Config {
    let mut v: Value = serde_json::from_str(include_str!("../../../../apibond.example.json")).unwrap();
    v["backends"]["server-a"]["base_url"] = json!("http://127.0.0.1:1/v1");
    v["backends"]["server-b"]["base_url"] = json!("http://127.0.0.1:2/v1");
    v["backends"]["server-b"]["apis"] = json!(["openai", "anthropic", "responses"]);
    serde_json::from_value(v).unwrap()
}

fn route<'a>(alias: &'a str, session: Option<&'a str>) -> Route<'a> {
    Route { alias, api: Api::Openai, scope: [0; 32], session, explicit: None, owners: vec![], needs_pin: false }
}

/// Ported from the original `shared_backend_capacity_and_map_lru`. A full
/// backend is now `Full` (the call waits) instead of an immediate 503.
#[test]
fn shared_backend_capacity_and_map_lru() {
    let mut cfg = config();
    cfg.limits.max_open_requests = 1;
    cfg.routing.max_sessions_per_model = 2;
    cfg.backends.get_mut("server-a").unwrap().capacity = 1;
    cfg.models.get_mut("bonded-model").unwrap().backends.truncate(1);
    cfg.models.insert("second-model".into(), cfg.models["bonded-model"].clone());
    let app = Routing::new(cfg, &ProcessEnv).unwrap();
    let Selected::Ok(first) = app.select(&route("bonded-model", Some("a"))) else { panic!("first selection") };
    assert!(matches!(app.select(&route("second-model", Some("b"))), Selected::Full));
    drop(first);
    let Selected::Ok(b) = app.select(&route("bonded-model", Some("b"))) else { panic!() };
    drop(b);
    let Selected::Ok(c) = app.select(&route("bonded-model", Some("c"))) else { panic!() };
    drop(c);
    assert_eq!(app.status()["models"]["bonded-model"], 2);
}

/// Ported from the original `review_state_lru_is_bounded_and_collisions_need_a_pin`.
#[test]
fn review_state_lru_is_bounded_and_collisions_need_a_pin() {
    let app = Routing::new(config(), &ProcessEnv).unwrap();
    for i in 0..110000 {
        app.remember([0; 32], "openai", format!("resp_{i}"), "bonded-model", 0);
    }
    assert_eq!(app.status()["state_entries"], 100000);
    app.remember([0; 32], "openai", "resp_collision".into(), "bonded-model", 0);
    app.remember([0; 32], "openai", "resp_collision".into(), "bonded-model", 1);
    assert!(app.owner([0; 32], "openai", "resp_collision").is_none());
}

/// Ported from the original `review_sorting_snapshots_remain_ordered_with_live_counter_changes`.
#[test]
fn review_sorting_snapshots_remain_ordered_with_live_counter_changes() {
    let mut cfg = config();
    let template = cfg.backends["server-a"].clone();
    cfg.backends.clear();
    let mut bindings = Vec::new();
    for i in 0..32 {
        let id = format!("b{i:02}");
        cfg.backends.insert(id.clone(), template.clone());
        bindings.push(apibond_config::Binding { backend: id, model: "actual-model".into() });
    }
    cfg.models.get_mut("bonded-model").unwrap().backends = bindings;
    let app = Routing::new(cfg, &ProcessEnv).unwrap();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let changing = app.clone();
    let done = stop.clone();
    let worker = std::thread::spawn(move || {
        let mut count = 0;
        while !done.load(Ordering::Relaxed) {
            for b in &changing.backends {
                b.queue.store(count % 11, Ordering::Relaxed);
                count += 1;
            }
        }
    });
    for _ in 0..100000 {
        let Selected::Ok(selection) = app.select(&route("bonded-model", None)) else { panic!("capacity 64 x 32 is never full here") };
        drop(selection);
    }
    stop.store(true, Ordering::Relaxed);
    worker.join().unwrap();
}

/// Concept §5: a full pinned backend makes the call wait for capacity, and
/// the wait ends as soon as capacity is given back (no timer, no retry loop).
#[tokio::test]
async fn a_full_backend_makes_the_call_wait_until_capacity_is_given_back() {
    let mut cfg = config();
    for b in cfg.backends.values_mut() {
        b.capacity = 1;
    }
    let app = Routing::new(cfg, &ProcessEnv).unwrap();
    let Selected::Ok(held) = app.select(&route("bonded-model", Some("s"))) else { panic!() };
    let backend = held.backend.id.clone();
    let waiting = {
        let app = app.clone();
        tokio::spawn(async move { app.select_wait(&route("bonded-model", Some("s")), Instant::now() + Duration::from_secs(10)).await.map(|s| s.backend.id.clone()) })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!waiting.is_finished(), "the pinned backend is full: the call waits");
    drop(held);
    let moved = tokio::time::timeout(Duration::from_secs(2), waiting).await.unwrap().unwrap().unwrap();
    assert_eq!(moved, backend, "the session stays on its backend");
    let Selected::Ok(held) = app.select(&route("bonded-model", Some("s"))) else { panic!() };
    let error = app.select_wait(&route("bonded-model", Some("s")), Instant::now() + Duration::from_millis(30)).await.err().unwrap();
    assert_eq!(error.status, 503);
    drop(held);
}

/// Without any backend that serves the API family there is nothing to wait for.
#[tokio::test]
async fn no_eligible_backend_fails_at_once() {
    let app = Routing::new(config(), &ProcessEnv).unwrap();
    let mut r = route("bonded-model", None);
    r.api = Api::Embeddings;
    let started = Instant::now();
    let error = app.select_wait(&r, Instant::now() + Duration::from_secs(10)).await.err().unwrap();
    assert_eq!(error.status, 503);
    assert!(started.elapsed() < Duration::from_secs(1));
}
