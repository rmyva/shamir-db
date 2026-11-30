use std::sync::Arc;
use std::time::Duration;

use shamir_test_diag::FlakeGuard;

pub mod wait_tests;

#[tokio::test]
async fn no_per_follower_state() {
    let guard = FlakeGuard::with_watchdog("repl_no_per_follower_state", Duration::from_secs(5));
    let feed = shamir_tx::RepoChangefeed::new(Arc::new(TestChangelogStore));
    let mut pulls = Vec::new();
    for _ in 0..16 {
        let notify = feed.tail_notify();
        pulls.push(tokio::spawn(async move {
            let mut notified = Box::pin(notify.notified_owned());
            notified.as_mut().enable();
            notified.await;
        }));
    }
    tokio::task::yield_now().await;
    feed.notify_tail_waiters();
    for pull in pulls {
        pull.await.unwrap();
    }
    guard.mark("sixteen-pulls-woke");
}

struct TestChangelogStore;

#[async_trait::async_trait]
impl shamir_tx::ChangelogStore for TestChangelogStore {
    async fn put(
        &self,
        _key: bytes::Bytes,
        _value: bytes::Bytes,
    ) -> Result<(), shamir_tx::ChangelogError> {
        Ok(())
    }

    async fn range_from(
        &self,
        _from_key: bytes::Bytes,
        _limit: usize,
    ) -> Result<Vec<bytes::Bytes>, shamir_tx::ChangelogError> {
        Ok(Vec::new())
    }
}
