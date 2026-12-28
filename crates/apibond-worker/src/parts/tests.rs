use super::*;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("apibond-parts-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn head(series: &str, index: u32, count: u32, total: u64) -> PartHead {
    PartHead { series: series.into(), index, count, total }
}

/// Parts out of order and duplicated: exactly one store completes the
/// series, and a waiting call wakes with the parts in index order.
#[tokio::test]
async fn out_of_order_and_duplicate_parts_complete_the_series_once() {
    let store = Arc::new(PartStore::new(scratch("order"), Duration::from_secs(600)));
    let waiting = {
        let store = store.clone();
        tokio::spawn(async move { store.wait("s1", 3, 9, Instant::now() + Duration::from_secs(5)).await })
    };
    let mut wins = 0;
    for index in [2, 0, 2, 1, 0] {
        let bytes = Bytes::from(format!("{index}{index}{index}"));
        if store.put(&head("s1", index, 3, 9), &bytes).await.unwrap() {
            wins += 1;
        }
    }
    assert_eq!(wins, 1);
    let series = tokio::time::timeout(Duration::from_secs(2), waiting).await.unwrap().unwrap().unwrap();
    let mut body = Vec::new();
    for (path, _) in &series.parts {
        let Part::File(path) = path else { panic!("shared store should use files") };
        body.extend(std::fs::read(path).unwrap());
    }
    assert_eq!(body, b"000111222");
    store.remove("s1").await;
    assert!(!store.dir("s1").exists());
}

/// Concurrent storers of the same series: still one completion.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_stores_complete_once() {
    let store = Arc::new(PartStore::new(scratch("concurrent"), Duration::from_secs(600)));
    let mut tasks = Vec::new();
    for round in 0..3 {
        for index in 0..8u32 {
            let store = store.clone();
            tasks.push(tokio::spawn(async move {
                let _ = round;
                store.put(&head("c", index, 8, 8), &Bytes::from_static(b"x")).await.unwrap()
            }));
        }
    }
    let mut wins = 0;
    for task in tasks {
        wins += usize::from(task.await.unwrap());
    }
    assert_eq!(wins, 1);
}

#[tokio::test]
async fn a_wrong_length_or_missing_parts_end_at_the_deadline() {
    let store = PartStore::new(scratch("missing"), Duration::from_secs(600));
    store.put(&head("m", 0, 2, 4), &Bytes::from_static(b"ab")).await.unwrap();
    let error = store.wait("m", 2, 4, Instant::now() + Duration::from_millis(50)).await.unwrap_err();
    assert!(error.contains("deadline"));
}

#[tokio::test]
async fn a_new_series_sweeps_stale_ones() {
    let root = scratch("sweep");
    let store = PartStore::new(&root, Duration::from_millis(1));
    store.put(&head("old", 0, 2, 2), &Bytes::from_static(b"a")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    store.put(&head("new", 0, 2, 2), &Bytes::from_static(b"a")).await.unwrap();
    assert!(!root.join("old").exists());
    assert!(root.join("new").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reserved_series_stays_in_order_without_files_and_charges_outstanding_writes() {
    let root = scratch("ram");
    let store = Arc::new(PartStore::with_budget(&root, Duration::from_secs(60), 4096));
    let data = Bytes::from(vec![1; 1200]);
    let tail = Bytes::from(vec![2; 1200]);
    let pending = {
        let s = store.clone();
        tokio::spawn(async move { s.wait("a", 2, 2400, Instant::now() + Duration::from_secs(2)).await.unwrap() })
    };
    assert!(!store.put(&head("a", 1, 2, 2400), &tail).await.unwrap());
    assert!(store.reserved_bytes() >= 2400);
    assert!(!store.put(&head("a", 1, 2, 2400), &tail).await.unwrap());
    assert!(store.put(&head("a", 1, 2, 2400), &data).await.is_err());
    assert!(store.put(&head("a", 0, 2, 2400), &data).await.unwrap());
    let a = pending.await.unwrap();
    assert_eq!(store.stats().memory_series, 1);
    assert_eq!(store.stats().budget_bytes, 4096);
    assert_eq!(store.stats().file_series, 0);
    assert!(!root.exists());
    let Part::Memory(first) = &a.parts[0].0 else { panic!() };
    assert_eq!(first.as_ptr(), data.as_ptr());
    let Part::Memory(last) = &a.parts[1].0 else { panic!() };
    assert_eq!(last.as_ptr(), tail.as_ptr());
    let write = last.slice(4..);
    drop(a);
    store.remove("a").await;
    assert!(store.reserved_bytes() >= 2400);
    assert!(!store.put(&head("b", 1, 2, 2400), &tail).await.unwrap());
    assert!(root.join("b/1.part").exists());
    drop(write);
    assert_eq!(store.reserved_bytes(), 0);
    assert!(store.put(&head("b", 0, 2, 2400), &data).await.unwrap());
    let b = store.wait("b", 2, 2400, Instant::now() + Duration::from_secs(1)).await.unwrap();
    assert!(b.parts.iter().all(|p| matches!(p.0, Part::File(_))));
    store.remove("b").await;
    assert_eq!(store.stats().memory_series, 1);
    assert_eq!(store.stats().file_series, 1);
    assert_eq!(store.stats().reserved_bytes, 0);
    assert!(!root.join("b").exists());
}

#[tokio::test]
async fn cancellation_is_seen_before_selection_and_with_an_unpolled_body() {
    for budget in [0, 4096] {
        let root = scratch(&format!("abort-watch-{budget}"));
        let store = PartStore::with_budget(&root, Duration::from_secs(60), budget);
        let other = PartStore::new(&root, Duration::from_secs(60));
        let sender = if budget == 0 { &other } else { &store };
        for id in ["early", "busy"] {
            store.put(&head(id, 0, 2, 2), &Bytes::from_static(b"x")).await.unwrap();
            let pin = store.pin(id);
            let aborted = pin.aborted();
            tokio::pin!(aborted);
            if id == "busy" {
                assert!(futures_util::poll!(&mut aborted).is_pending());
            }
            sender.put(&PartHead::abort(id.into()), &Bytes::new()).await.unwrap();
            tokio::time::timeout(Duration::from_secs(1), aborted).await.unwrap();
            store.remove(id).await;
            assert_eq!(store.reserved_bytes(), 0);
        }
    }
}

#[tokio::test]
async fn consuming_the_last_chunk_does_not_cancel_the_running_request() {
    let store = PartStore::with_budget(scratch("abort-final"), Duration::from_secs(60), 4096);
    let pin = store.pin("series");
    let aborted = pin.aborted();
    tokio::pin!(aborted);
    store.put(&head("series", 0, 2, 2), &Bytes::from_static(b"x")).await.unwrap();
    assert!(futures_util::poll!(&mut aborted).is_pending());
    store.put(&head("series", 1, 2, 2), &Bytes::from_static(b"x")).await.unwrap();
    for i in 0..2 {
        store.chunk("series", 2, 2, i, Instant::now() + Duration::from_secs(1)).await.unwrap().unwrap();
    }
    assert!(futures_util::poll!(&mut aborted).is_pending());
    store.put(&PartHead::abort("series".into()), &Bytes::new()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(1), aborted).await.unwrap();
    assert_eq!(store.reserved_bytes(), 0);
}

#[tokio::test]
async fn abort_works_before_during_and_after_arrival() {
    let root = scratch("abort");
    let store = PartStore::with_budget(&root, Duration::from_secs(60), 4096);
    let data = Bytes::from_static(b"x");
    for count in 0..=2 {
        let id = count.to_string();
        for i in 0..count {
            store.put(&head(&id, i, 2, 2), &data).await.unwrap();
        }
        store.put(&PartHead::abort(id.clone()), &Bytes::new()).await.unwrap();
        assert!(!store.put(&head(&id, 0, 2, 2), &data).await.unwrap());
        assert!(store.wait(&id, 2, 2, Instant::now() + Duration::from_secs(60)).await.is_err());
        assert_eq!(store.reserved_bytes(), 0);
        assert!(store.waiters.lock().is_empty());
        assert_eq!(store.stats().memory_series, 0);
        assert!(!root.exists());
    }
}

#[tokio::test]
async fn abandoned_series_expire_but_calls_waiting_for_capacity_stay_pinned() {
    let store = Arc::new(PartStore::with_budget(scratch("expire"), Duration::from_millis(15), 4096));
    let pin = store.pin("active");
    store.start_sweeper();
    store.put(&head("active", 0, 1, 1), &Bytes::from_static(b"a")).await.unwrap();
    let charge = store.reserved_bytes();
    store.put(&head("orphan", 0, 2, 2), &Bytes::from_static(b"b")).await.unwrap();
    assert!(store.reserved_bytes() > charge);
    tokio::time::timeout(Duration::from_secs(2), async {
        while store.reserved_bytes() > charge {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(store.reserved_bytes(), charge);
    drop(pin);
    store.remove("active").await;
    assert_eq!(store.reserved_bytes(), 0);
}

#[tokio::test]
async fn file_workers_share_completion_and_aborts_after_restart() {
    let root = scratch("restart");
    let a = PartStore::new(&root, Duration::from_secs(10));
    let b = PartStore::new(&root, Duration::from_secs(10));
    let data = Bytes::from_static(b"x");
    assert!(!a.put(&head("shared", 0, 2, 2), &data).await.unwrap());
    let (ready, winner) = tokio::join!(a.wait("shared", 2, 2, Instant::now() + Duration::from_secs(2)), async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        b.put(&head("shared", 1, 2, 2), &data).await
    });
    assert!(winner.unwrap());
    assert_eq!(ready.unwrap().len, 2);
    b.put(&PartHead::abort("shared".into()), &Bytes::new()).await.unwrap();
    assert!(!a.put(&head("shared", 1, 2, 2), &data).await.unwrap());
    assert!(!root.join("shared").exists());
    assert!(b.put(&head("disk", 0, 1, 1), &data).await.unwrap());
    drop(b);
    let restarted = PartStore::new(&root, Duration::from_secs(10));
    assert_eq!(restarted.wait("disk", 1, 1, Instant::now() + Duration::from_secs(1)).await.unwrap().len, 1);
    restarted.remove("disk").await;
}

#[tokio::test]
async fn a_restarted_worker_continues_a_partial_spill_when_memory_is_free() {
    let root = scratch("spill-restart");
    let first = PartStore::with_budget(&root, Duration::from_secs(60), 1);
    first.put(&head("persist", 0, 2, 2), &Bytes::from_static(b"a")).await.unwrap();
    drop(first);
    let second = PartStore::with_budget(&root, Duration::from_secs(60), 4096);
    assert!(second.put(&head("persist", 1, 2, 2), &Bytes::from_static(b"b")).await.unwrap());
    assert_eq!(second.reserved_bytes(), 0);
    let complete = second.wait("persist", 2, 2, Instant::now() + Duration::from_secs(1)).await.unwrap();
    assert!(complete.parts.iter().all(|p| matches!(p.0, Part::File(_))));
    second.remove("persist").await;
}

#[tokio::test]
async fn abort_wakes_a_waiting_call_and_late_parts_do_not_restore_its_reservation() {
    let store = Arc::new(PartStore::with_budget(scratch("waiting-abort"), Duration::from_secs(60), 4096));
    let data = Bytes::from_static(b"x");
    store.put(&head("abandoned", 0, 2, 2), &data).await.unwrap();
    let waiter = {
        let store = store.clone();
        tokio::spawn(async move { store.wait("abandoned", 2, 2, Instant::now() + Duration::from_secs(30)).await })
    };
    tokio::task::yield_now().await;
    store.put(&PartHead::abort("abandoned".into()), &Bytes::new()).await.unwrap();
    assert!(tokio::time::timeout(Duration::from_secs(1), waiter).await.unwrap().unwrap().is_err());
    assert!(!store.put(&head("abandoned", 1, 2, 2), &data).await.unwrap());
    assert_eq!(store.reserved_bytes(), 0);
    assert!(store.waiters.lock().is_empty());
}

#[tokio::test]
async fn a_burst_of_aborts_cannot_evict_live_cancellations_and_pin_late_parts() {
    let root = scratch("abort-burst");
    let store = PartStore::with_budget(&root, Duration::from_secs(600), 8192);
    // Exercise the same admission decision as a real burst without thousands
    // of filesystem calls for abandoned IDs with no body.
    {
        let mut cache = store.cache.lock();
        for i in 0..8192 {
            assert!(cache.remember_abort(&i.to_string()));
        }
    }
    let late = Bytes::from_static(b"x");
    store.put(&head("overflow", 0, 2, 2), &late).await.unwrap();
    assert!(store.reserved_bytes() > 0);
    store.put(&PartHead::abort("overflow".into()), &Bytes::new()).await.unwrap();
    assert!(root.join("overflow.aborted").exists());
    for id in ["0", "4096", "8191", "overflow"] {
        assert!(!store.put(&head(id, 1, 2, 2), &late).await.unwrap());
        assert_eq!(store.reserved_bytes(), 0);
    }
    assert!(store.put(&head("fresh", 0, 1, 1), &late).await.unwrap());
    let fresh = store.wait("fresh", 1, 1, Instant::now() + Duration::from_secs(1)).await.unwrap();
    assert_eq!(fresh.len, 1);
    drop(fresh);
    store.remove("fresh").await;
    assert_eq!(store.reserved_bytes(), 0);
    assert!(!store.put(&head("fresh", 0, 1, 1), &late).await.unwrap());
    assert_eq!(store.stats().memory_series, 1);
    assert_eq!(store.reserved_bytes(), 0);
    // Saturate the independent completion list, then publish one more
    // cancellation marker. It must not evict the oldest successful ID.
    {
        let mut cache = store.cache.lock();
        for i in 1..8192 {
            cache.retire(&format!("done-{i}"), false);
        }
    }
    store.put(&PartHead::abort("overflow2".into()), &Bytes::new()).await.unwrap();
    store.remove("overflow2").await;
    assert!(!store.put(&head("fresh", 0, 1, 1), &late).await.unwrap());
    assert_eq!(store.reserved_bytes(), 0);
    let restarted = PartStore::with_budget(root, Duration::from_secs(600), 8192);
    assert!(!restarted.put(&head("overflow", 1, 2, 2), &late).await.unwrap());
    assert_eq!(restarted.reserved_bytes(), 0);
}

#[tokio::test]
async fn abort_does_not_delete_files_until_the_relay_releases_its_pin() {
    let root = scratch("file-pin");
    for (id, budget) in [("shared", 0), ("spill", 1)] {
        let store = PartStore::with_budget(&root, Duration::from_secs(60), budget);
        let other = PartStore::new(&root, Duration::from_secs(60));
        let sender = if budget == 0 { &other } else { &store };
        for i in 0..2 {
            store.put(&head(id, i, 2, 2), &Bytes::from_static(b"X")).await.unwrap();
        }
        let _pin = store.pin(id);
        let series = store.wait(id, 2, 2, Instant::now() + Duration::from_secs(1)).await.unwrap();
        let Part::File(next) = &series.parts[1].0 else { panic!() };
        sender.put(&PartHead::abort(id.into()), &Bytes::new()).await.unwrap();
        sender.put(&head(id, 1, 2, 2), &Bytes::from_static(b"X")).await.unwrap();
        assert_eq!(tokio::fs::read(next).await.unwrap(), b"X");
        store.remove(id).await;
        assert!(!store.dir(id).exists());
    }
}
