use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use scc::HashMap as SccMap;
use shamir_test_diag::FlakeGuard;

use crate::changefeed::{ChangelogError, ChangelogStore, RepoChangefeed};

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
