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
