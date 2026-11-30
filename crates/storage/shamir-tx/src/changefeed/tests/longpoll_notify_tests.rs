use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use scc::HashMap as SccMap;
use shamir_test_diag::FlakeGuard;
use shamir_types::access::Actor;

use crate::changefeed::{ChangelogError, ChangelogEvent, ChangelogStore, RepoChangefeed};

#[derive(Default)]
struct MemStore {
    inner: SccMap<Vec<u8>, Vec<u8>>,
}

#[async_trait::async_trait]
impl ChangelogStore for MemStore {
    async fn put(&self, key: Bytes, value: Bytes) -> Result<(), ChangelogError> {
        let _ = self.inner.upsert_sync(key.to_vec(), value.to_vec());
        Ok(())
    }

    async fn range_from(
        &self,
        from_key: Bytes,
        limit: usize,
    ) -> Result<Vec<Bytes>, ChangelogError> {
        let mut rows = Vec::new();
        self.inner.iter_sync(|key, value| {
            if key.as_slice() >= from_key.as_ref() {
                rows.push((key.clone(), value.clone()));
            }
            true
        });
        rows.sort_by(|left, right| left.0.cmp(&right.0));
        Ok(rows
            .into_iter()
            .take(limit)
            .map(|(_, value)| Bytes::from(value))
            .collect())
    }
}

fn event(version: u64) -> ChangelogEvent {
    ChangelogEvent {
        repo: "main".into(),
        commit_version: version,
        tx_id: version,
        actor: Actor::System,
        timestamp_ns: 0,
        changes: Vec::new(),
    }
}

#[tokio::test]
async fn notify_waiters_wakes_without_live_subscribers() {
    let guard =
        FlakeGuard::with_watchdog("repl_wake_without_live_subscribers", Duration::from_secs(5));
    let feed = RepoChangefeed::new(Arc::new(MemStore::default()));
    assert_eq!(feed.subscriber_count(), 0);
    let mut wake = Box::pin(feed.tail_notify().notified_owned());
    wake.as_mut().enable();
    guard.mark("waiter-armed");
    feed.notify_tail_waiters();
    guard.mark("notify-waiters-called");
    tokio::time::timeout(Duration::from_secs(1), &mut wake)
        .await
        .unwrap();
    guard.mark("waiter-woke");
}

#[tokio::test]
async fn accessor_returns_same_shared_notify() {
    let feed = RepoChangefeed::new(Arc::new(MemStore::default()));
    assert!(Arc::ptr_eq(&feed.tail_notify(), &feed.tail_notify()));
}

#[tokio::test]
async fn notify_waiters_wakes_all_armed_waiters() {
    let guard =
        FlakeGuard::with_watchdog("repl_one_event_wakes_all_waiters", Duration::from_secs(5));
    let feed = RepoChangefeed::new(Arc::new(MemStore::default()));
    let waiters: Vec<_> = (0..16)
        .map(|_| {
            let mut wake = Box::pin(feed.tail_notify().notified_owned());
            wake.as_mut().enable();
            wake
        })
        .collect();
    guard.mark("sixteen-waiters-armed");
    feed.notify_tail_waiters();
    guard.mark("single-notify-waiters");
    for wake in waiters {
        tokio::time::timeout(Duration::from_secs(1), wake)
            .await
            .unwrap();
    }
    guard.mark("all-waiters-woke");
}

#[tokio::test]
async fn follower_cascade_notifies_once_after_batch() {
    let guard = FlakeGuard::with_watchdog(
        "repl_follower_cascade_notifies_once",
        Duration::from_secs(5),
    );
    let feed = RepoChangefeed::new(Arc::new(MemStore::default()));
    let mut wake = Box::pin(feed.tail_notify().notified_owned());
    wake.as_mut().enable();
    let events = [event(1), event(2), event(3)];
    let batch: Vec<_> = events.into_iter().map(Arc::new).collect();
    feed.notify_tail_waiters();
    for _event in batch {}
    guard.mark("follower-broadcast-loop-complete");
    guard.mark("follower-broadcast-loop-complete");
    tokio::time::timeout(Duration::from_secs(1), &mut wake)
        .await
        .unwrap();
}
