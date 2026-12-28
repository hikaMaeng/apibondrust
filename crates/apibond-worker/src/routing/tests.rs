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
    Route { alias, api: Api::Openai, scope: [0; 32], session, explicit: None, owners: vec![], needs_pin: false, speech_control: false, capabilities: &[], batch_models: &[] }
}

#[test]
fn an_incomplete_upload_releases_only_its_own_new_pin() {
    let mut cfg = config();
    cfg.backends.get_mut("server-a").unwrap().capacity = 3;
    let app = Routing::new(cfg, &ProcessEnv).unwrap();
    let mut request = route("bonded-model", Some("upload"));
    request.explicit = Some("server-a");
    let sessions = &app.pools["bonded-model"].sessions;
    let select = || app.try_select_with_session(&request, true).unwrap().unwrap();
    let (first, second) = (select(), select());
    drop(first);
    assert_eq!(sessions.lock().entries.len(), 1);
    drop(second);
    assert!(sessions.lock().entries.is_empty());
    assert!(sessions.lock().counts.is_empty());
    let (first, second) = (select(), select());
    second.confirm_session();
    drop((first, second));
    drop(select());
    assert_eq!(sessions.lock().entries.len(), 1);
    assert_eq!(sessions.lock().entries.peek_lru().unwrap().1.active, 0);
}

#[test]
fn automatic_upload_checks_all_bindings_but_explicit_upload_checks_only_its_target() {
    let mut cfg = config();
    let model = cfg.models.get_mut("bonded-model").unwrap();
    for binding in &mut model.backends {
        binding.capabilities = (binding.backend == "server-b").then(Vec::new);
    }
    let app = Routing::new(cfg, &ProcessEnv).unwrap();
    let mut request = route("bonded-model", Some("auto"));
    request.capabilities = &[Capability::ImageInput];
    assert_eq!(app.validate_upload_pool(&request).unwrap_err().status, 409);
    request.explicit = Some("server-a");
    app.validate_upload_pool(&request).unwrap();
    request.explicit = Some("server-b");
    assert_eq!(app.validate_upload_pool(&request).unwrap_err().status, 409);
    request.capabilities = &[];
    app.validate_upload_pool(&request).unwrap();
    request.explicit = Some("unknown");
    assert_eq!(app.validate_upload_pool(&request).unwrap_err().status, 400);
}

#[test]
fn automatic_upload_preserves_a_live_pin_until_failover_is_verified() {
    let app = Routing::new(config(), &ProcessEnv).unwrap();
    let mut request = route("bonded-model", Some("existing"));
    request.explicit = Some("server-a");
    let selected = app.try_select(&request).unwrap().unwrap();
    let pinned = selected.backend.clone();
    drop(selected);
    request.explicit = None;
    let upload = app.try_select_with_session(&request, true).unwrap().unwrap();
    assert_eq!(upload.backend.id, "server-a");
    drop(upload);
    pinned.record_probe(false, Instant::now());
    let sessions = &app.pools["bonded-model"].sessions;
    let binding = sessions.lock().entries.peek_lru().unwrap().1.binding;
    assert!(matches!(app.try_select_with_session(&request, true), Err(RouteError { status: 503, .. })));
    assert_eq!(sessions.lock().entries.peek_lru().unwrap().1.binding, binding);
    assert_eq!(app.try_select(&request).unwrap().unwrap().backend.id, "server-b");
}

#[test]
fn provisional_upload_cannot_evict_a_live_pin_but_can_reclaim_expired_slots() {
    let mut cfg = config();
    cfg.limits.max_open_requests = 1;
    cfg.routing.max_sessions_per_model = 2;
    cfg.routing.session_ttl_secs = 1;
    let ttl = std::time::Duration::from_secs(cfg.routing.session_ttl_secs);
    let app = Routing::new(cfg, &ProcessEnv).unwrap();
    drop(app.try_select(&route("bonded-model", Some("old"))).unwrap().unwrap());
    drop(app.try_select(&route("bonded-model", Some("live"))).unwrap().unwrap());
    let mut upload = route("bonded-model", Some("new"));
    upload.explicit = Some("server-a");
    assert!(matches!(app.try_select_with_session(&upload, true), Err(RouteError { status: 503, .. })));
    let sessions = &app.pools["bonded-model"].sessions;
    sessions.lock().entries.get_mut(&([0; 32], "old".into())).unwrap().last -= ttl;
    drop(app.try_select_with_session(&upload, true).unwrap().unwrap());
    assert_eq!(sessions.lock().entries.len(), 1);
    assert!(sessions.lock().entries.contains(&([0; 32], "live".into())));
}

#[tokio::test]
async fn stateful_request_waits_and_cannot_use_an_abandoned_upload_as_a_pin() {
    let mut cfg = config();
    cfg.backends.get_mut("server-a").unwrap().capacity = 3;
    let app = Routing::new(cfg, &ProcessEnv).unwrap();
    let mut upload = route("bonded-model", Some("shared"));
    upload.explicit = Some("server-a");
    let mut stateful = route("bonded-model", Some("shared"));
    stateful.needs_pin = true;
    let first = app.try_select_with_session(&upload, true).unwrap().unwrap();
    let waiting = app.select_wait(&stateful, Instant::now() + std::time::Duration::from_secs(1));
    tokio::pin!(waiting);
    assert!(futures_util::poll!(&mut waiting).is_pending());
    drop(first);
    assert!(matches!(waiting.await, Err(RouteError { status: 409, .. })));
    let second = app.try_select_with_session(&upload, true).unwrap().unwrap();
    drop(app.try_select(&upload).unwrap().unwrap());
    drop(second);
    assert_eq!(app.try_select(&stateful).unwrap().unwrap().backend.id, "server-a");
}

#[test]
fn priorities_order_idle_backends_per_model_and_break_ties_by_registration() {
    let mut config = config();
    config.backends.get_mut("server-b").unwrap().capacity = 2;
    let mut first_model = config.models.remove("bonded-model").unwrap();
    first_model.backends.reverse();
    first_model.backends[0].priority = Some(i64::MIN);
    first_model.backends[1].priority = Some(i64::MIN);
    let mut second_model = first_model.clone();
    second_model.backends[0].priority = Some(i64::MAX);
    second_model.backends[1].priority = None;
    config.models.insert("bonded-model".into(), first_model);
    config.models.insert("second-model".into(), second_model);
    let app = Routing::new(config, &ProcessEnv).unwrap();

    for session in ["earlier", "later"] {
        let selection = app.try_select(&route("bonded-model", Some(session))).unwrap().unwrap();
        assert_eq!(selection.backend.id, "server-b");
    }
    let first = app.try_select(&route("bonded-model", None)).unwrap().unwrap();
    let second = app.try_select(&route("bonded-model", None)).unwrap().unwrap();
    assert_eq!(first.backend.id, "server-b");
    assert_eq!(second.backend.id, "server-a", "an idle backend goes first");
    let third = app.try_select(&route("bonded-model", None)).unwrap().unwrap();
    let fourth = app.try_select(&route("bonded-model", None)).unwrap().unwrap();
    assert_eq!(third.backend.id, "server-b", "the first registered backend has a free slot");
    assert_eq!(fourth.backend.id, "server-a", "the first registered backend is full");
    drop((first, second, third, fourth));

    let selection = app.try_select(&route("second-model", None)).unwrap().unwrap();
    assert_eq!(selection.backend.id, "server-a", "an omitted priority is zero in a prioritized pool");
    drop(selection);
    app.backends[1].queue.store(1, Ordering::Relaxed);
    let selection = app.try_select(&route("bonded-model", None)).unwrap().unwrap();
    assert_eq!(selection.backend.id, "server-a", "an upstream queue makes a backend busy");
}

#[test]
fn priority_first_fills_each_tier_and_keeps_pins_on_reload() {
    let mut cfg = config();
    let mut template = cfg.backends["server-a"].clone();
    template.capacity = 2;
    cfg.backends.clear();
    let model = cfg.models.get_mut("bonded-model").unwrap();
    model.backends.clear();
    for (id, priority) in [("slow", 3), ("mac-a", 2), ("mac-b", 2), ("fast", 1)] {
        cfg.backends.insert(id.into(), template.clone());
        model.backends.push(apibond_config::Binding { backend: id.into(), model: "actual".into(), priority: Some(priority), capabilities: None });
    }
    let table = RoutingTable::new(cfg.clone(), &ProcessEnv).unwrap();
    let mut pinned = route("bonded-model", Some("existing"));
    pinned.explicit = Some("slow");
    assert_eq!(table.snapshot().try_select(&pinned).unwrap().unwrap().backend.id, "slow");
    pinned.explicit = None;

    cfg.models.get_mut("bonded-model").unwrap().priority_first = true;
    table.apply(&serde_json::to_vec(&cfg).unwrap(), &ProcessEnv).unwrap();
    let app = table.snapshot();
    assert_eq!(app.try_select(&pinned).unwrap().unwrap().backend.id, "slow");
    let mut explicit = route("bonded-model", None);
    explicit.explicit = Some("mac-b");
    assert_eq!(app.try_select(&explicit).unwrap().unwrap().backend.id, "mac-b");

    let mut held = Vec::new();
    for (i, expected) in ["fast", "fast", "mac-a", "mac-b", "mac-a", "mac-b", "slow", "slow"].iter().enumerate() {
        let selection = app.try_select(&route("bonded-model", Some(&format!("new-{i}")))).unwrap().unwrap();
        assert_eq!(&selection.backend.id, expected);
        held.push(selection);
    }
    assert!(matches!(app.select(&route("bonded-model", None)), Selected::Full));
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
        bindings.push(apibond_config::Binding { backend: id, model: "actual-model".into(), priority: None, capabilities: None });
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

#[test]
fn reload_keeps_in_flight_capacity_across_shrink_remove_and_readd() {
    let mut config = config();
    config.backends.get_mut("server-a").unwrap().capacity = 2;
    let table = RoutingTable::new(config.clone(), &ProcessEnv).unwrap();
    let old = table.snapshot();
    let mut route = route("bonded-model", None);
    route.explicit = Some("server-a");
    let Selected::Ok(first) = old.select(&route) else { panic!("first call") };
    let Selected::Ok(second) = old.select(&route) else { panic!("second call") };

    let mut smaller = config.clone();
    smaller.backends.get_mut("server-a").unwrap().capacity = 1;
    table.apply(&serde_json::to_vec(&smaller).unwrap(), &ProcessEnv).unwrap();
    assert_eq!(table.status()["backends"][0]["active"], 2);
    assert!(matches!(table.snapshot().select(&route), Selected::Full));
    drop(first);
    assert!(matches!(table.snapshot().select(&route), Selected::Full));

    let mut removed = smaller.clone();
    removed.models.get_mut("bonded-model").unwrap().backends.retain(|binding| binding.backend != "server-a");
    removed.backends.remove("server-a");
    table.apply(&serde_json::to_vec(&removed).unwrap(), &ProcessEnv).unwrap();
    table.apply(&serde_json::to_vec(&smaller).unwrap(), &ProcessEnv).unwrap();
    assert_eq!(table.status()["backends"][0]["active"], 1);
    assert!(matches!(table.snapshot().select(&route), Selected::Full));
    drop(second);
    assert!(matches!(table.snapshot().select(&route), Selected::Ok(_)));
}

#[test]
fn owner_survives_reordering_but_a_retired_binding_stays_retired() {
    let mut config = config();
    let table = RoutingTable::new(config.clone(), &ProcessEnv).unwrap();
    let old = table.snapshot();
    old.remember([0; 32], "openai", "resp_before".into(), "bonded-model", 0);

    config.backends.insert("first".into(), config.backends["server-a"].clone());
    config.models.get_mut("bonded-model").unwrap().backends.push(apibond_config::Binding { backend: "first".into(), model: "new-model".into(), priority: None, capabilities: None });
    table.apply(&serde_json::to_vec(&config).unwrap(), &ProcessEnv).unwrap();
    let current = table.snapshot();
    let mut route = route("bonded-model", None);
    route.owners = vec![current.owner([0; 32], "openai", "resp_before").unwrap()];
    let Selected::Ok(selected) = current.select(&route) else { panic!("owner should still route") };
    assert_eq!(selected.backend.id, "server-a");
    drop(selected);

    let mut replaced = config.clone();
    replaced.models.get_mut("bonded-model").unwrap().backends[0].model = "replacement".into();
    table.apply(&serde_json::to_vec(&replaced).unwrap(), &ProcessEnv).unwrap();
    old.remember([0; 32], "openai", "resp_late".into(), "bonded-model", 0);
    table.apply(&serde_json::to_vec(&config).unwrap(), &ProcessEnv).unwrap();
    let current = table.snapshot();
    for id in ["resp_before", "resp_late"] {
        route.owners = vec![current.owner([0; 32], "openai", id).unwrap()];
        assert!(matches!(current.select(&route), Selected::Err(RouteError { status: 409, .. })));
    }
}
