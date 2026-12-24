use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use bytes::Bytes;
use shamir_db::engine::BoundedJournalRead;
use shamir_tx::{ChangeOp, ChangelogEvent, JournalRead, RecordChange};
use shamir_types::access::Actor;

use crate::subscriptions::cache::journal_page_cache::JournalPageCache;

fn page_of(version: u64, value_len: usize, confirmed: bool) -> BoundedJournalRead {
    BoundedJournalRead {
        read: JournalRead {
            events: vec![ChangelogEvent {
                repo: "main".to_owned(),
                commit_version: version,
                tx_id: 1,
                actor: Actor::System,
                timestamp_ns: 0,
                changes: vec![RecordChange {
                    table: "t".to_owned(),
                    key: Bytes::from_static(b"k"),
                    op: ChangeOp::Put,
                    value: Some(Bytes::from(vec![7; value_len])),
                }],
                table_incarnations: Vec::new(),
            }],
            gap_at: None,
        },
        sampled_w: version,
        bound: version,
        confirmed,
    }
}

async fn read(
    cache: &JournalPageCache,
    reads: &AtomicUsize,
    repo: u64,
    stamp: (u64, u64),
    confirmed: bool,
) -> BoundedJournalRead {
    cache
        .page(repo, stamp, 1, || async move {
            reads.fetch_add(1, Ordering::Relaxed);
            tokio::task::yield_now().await;
            Ok(page_of(stamp.0, 100, confirmed))
        })
        .await
        .expect("page")
}

#[tokio::test]
async fn subscribers_behind_one_commit_read_it_once() {
    let cache = Arc::new(JournalPageCache::new(1 << 20));
    let reads = Arc::new(AtomicUsize::new(0));
    let subscribers: Vec<_> = (0..100)
        .map(|_| {
            let (cache, reads) = (Arc::clone(&cache), Arc::clone(&reads));
            tokio::spawn(async move { read(&cache, &reads, 1, (5, 0), true).await })
        })
        .collect();
    for subscriber in subscribers {
        let page = subscriber.await.expect("join");
        assert_eq!(page.read.events[0].commit_version, 5);
    }
    assert_eq!(reads.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn a_copy_a_subscriber_changes_reaches_no_other() {
    let cache = JournalPageCache::new(1 << 20);
    let reads = AtomicUsize::new(0);
    let mut first = read(&cache, &reads, 1, (5, 0), true).await;
    first.read.events[0].changes.clear();
    let second = read(&cache, &reads, 1, (5, 0), true).await;
    assert_eq!(second.read.events[0].changes.len(), 1);
    assert_eq!(reads.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn a_new_commit_a_new_cut_and_another_repository_read_again() {
    let cache = JournalPageCache::new(1 << 20);
    let reads = AtomicUsize::new(0);
    read(&cache, &reads, 1, (5, 0), true).await;
    read(&cache, &reads, 2, (5, 0), true).await;
    read(&cache, &reads, 1, (6, 0), true).await;
    read(&cache, &reads, 1, (6, 3), true).await;
    // A caller behind the held stamp reads for itself.
    read(&cache, &reads, 1, (5, 0), true).await;
    assert_eq!(reads.load(Ordering::Relaxed), 5);
}

#[tokio::test]
async fn an_unconfirmed_page_is_read_again() {
    let cache = JournalPageCache::new(1 << 20);
    let reads = AtomicUsize::new(0);
    read(&cache, &reads, 1, (5, 0), false).await;
    read(&cache, &reads, 1, (5, 0), false).await;
    assert_eq!(reads.load(Ordering::Relaxed), 2);
    assert_eq!(cache.retained_bytes(), 0);
}

#[tokio::test]
async fn the_pages_held_stay_within_the_budget() {
    let cache = JournalPageCache::new(1_000);
    let reads = AtomicUsize::new(0);
    for repo in 0..50 {
        read(&cache, &reads, repo, (5, 0), true).await;
        assert!(cache.retained_bytes() <= 1_000);
    }
}
