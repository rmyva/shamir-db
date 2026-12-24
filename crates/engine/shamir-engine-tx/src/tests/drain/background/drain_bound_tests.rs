//! `drain_all` ends under a stream of writes, survives a dropped caller, and
//! the background drainer survives a panicked pass.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures::FutureExt;
use tokio::sync::Notify;

use crate::table::TableConfig;
use crate::tx::drainer::Drainer;

use super::super::drainer_tests::support::{make_repo, rid, seed_inflight_put};

const BOUND: Duration = Duration::from_secs(30);

#[tokio::test]
async fn drain_all_stops_at_the_version_visible_at_entry() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let gate = repo.tx_gate().await.unwrap();
    seed_inflight_put(&repo, "t", rid(1), "v", 1).await;
    gate.publish_committed_max(1);

    let drainer = Drainer::new();
    let next = Arc::new(AtomicU64::new(2));
    let (writer_repo, writer_gate) = (repo.clone(), Arc::clone(&gate));
    // A writer that commits between every two passes.
    drainer.test_set_pass_hook(move || {
        let (repo, gate) = (writer_repo.clone(), Arc::clone(&writer_gate));
        let version = next.fetch_add(1, Ordering::Relaxed);
        async move {
            seed_inflight_put(&repo, "t", rid(2), "v", version).await;
            gate.publish_committed_max(version);
        }
        .boxed()
    });

    let drained = tokio::time::timeout(BOUND, drainer.drain_all(&repo.core))
        .await
        .expect("drain_all never ended under a stream of writes")
        .unwrap();
    assert_eq!(drained, 1);
    assert_eq!(gate.durable_watermark(), 1);
}

#[tokio::test]
async fn detached_drain_finishes_after_its_caller_is_dropped() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let gate = repo.tx_gate().await.unwrap();
    seed_inflight_put(&repo, "t", rid(1), "v", 1).await;
    gate.publish_committed_max(1);

    let drainer = Arc::new(Drainer::new());
    let passed = Arc::new(Notify::new());
    let signal = Arc::clone(&passed);
    drainer.test_set_pass_hook(move || {
        signal.notify_one();
        async {}.boxed()
    });

    let lock = drainer.test_replaying_lock().await;
    let mut caller = Box::pin(Arc::clone(&drainer).drain_all_detached(repo.core.clone(), None));
    assert!(futures::poll!(caller.as_mut()).is_pending());
    drop(caller);
    drop(lock);

    tokio::time::timeout(BOUND, passed.notified())
        .await
        .expect("the drain stopped with its caller");
    assert_eq!(gate.durable_watermark(), 1);
}

#[tokio::test]
async fn background_drainer_survives_a_panicked_pass() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let gate = repo.tx_gate().await.unwrap();

    let drainer = repo.drainer();
    let passes = Arc::new(AtomicU64::new(0));
    let passed = Arc::new(Notify::new());
    let (count, signal) = (Arc::clone(&passes), Arc::clone(&passed));
    drainer.test_set_pass_hook(move || {
        signal.notify_one();
        let first = count.fetch_add(1, Ordering::Relaxed) == 0;
        async move { assert!(!first, "injected drain panic") }.boxed()
    });

    for version in 1..=2u64 {
        seed_inflight_put(&repo, "t", rid(version as u8), "v", version).await;
        gate.publish_committed_max(version);
        drainer.wake();
        tokio::time::timeout(BOUND, passed.notified())
            .await
            .unwrap_or_else(|_| panic!("version {version} was never drained"));
        assert_eq!(gate.durable_watermark(), version);
    }
}
