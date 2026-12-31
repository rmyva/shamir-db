use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use shamir_connect::server::conn_services::{PreparedPush, PushRejected, PushSink};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::engine::BoundedJournalRead;
use shamir_db::ShamirDb;
use shamir_query_types::subscription_wire::{decode_push, PushKind};
use shamir_tx::ChangelogEvent;
use tokio::sync::broadcast;

use crate::subscriptions::journal_drain::JournalDrain;
use crate::subscriptions::journal_source::JournalSource;

struct ExhaustedSource;

impl JournalSource for ExhaustedSource {
    async fn read(&self, _repo: &str, _from: u64) -> Result<BoundedJournalRead, String> {
        panic!("exhausted u64 cursor must not wrap into a history read")
    }

    async fn progress(&self, _repo: &str, _target: u64) -> Result<(), String> {
        panic!("exhausted cursor has no pending progress")
    }
}

// Replaces integer-only watermark tests: exercises the actual drain boundary.
#[tokio::test]
async fn maximum_cursor_never_wraps_to_zero() {
    let (_tx, rx) = broadcast::channel::<Arc<ChangelogEvent>>(1);
    let repos = vec!["main".to_owned()];
    let mut states = vec![JournalDrain::new(u64::MAX)];
    JournalDrain::run(
        &ExhaustedSource,
        &repos,
        &mut [rx],
        &mut states,
        true,
        |_, _| async { panic!("exhausted cursor cannot deliver") },
        |_, _| async { panic!("exhausted cursor cannot report a gap") },
    )
    .await
    .unwrap();
    assert_eq!(states[0].cursor, u64::MAX);
}

/// Accepts the gap frame only on the second attempt: a sink's transient
/// backpressure. Every attempt must carry the same required frame.
struct RetryGap(AtomicUsize);

/// Rejects every gap offer, for the closed-gate and backpressure outcomes.
struct RejectGap(AtomicUsize);

impl PushSink for RejectGap {
    fn prepare_push(&self, frame: Vec<u8>) -> Result<PreparedPush<'_>, PushRejected> {
        let gap = decode_push(&frame).unwrap();
        assert_eq!(gap.kind, PushKind::Gap);
        let attempts = &self.0;
        Ok(Box::new(move || {
            attempts.fetch_add(1, Ordering::Relaxed);
            Err(PushRejected)
        }))
    }
}

impl PushSink for RetryGap {
    fn prepare_push(&self, frame: Vec<u8>) -> Result<PreparedPush<'_>, PushRejected> {
        let gap = decode_push(&frame).unwrap();
        assert_eq!(gap.kind, PushKind::Gap);
        assert_eq!(gap.gap_at, Some(10));
        assert_eq!(gap.seq, 0);
        let attempts = &self.0;
        Ok(Box::new(move || {
            if attempts.fetch_add(1, Ordering::Relaxed) == 0 {
                Err(PushRejected)
            } else {
                Ok(())
            }
        }))
    }
}

// The journal gap is a required frame: the repo's delivery gate retries the
// rejected gap, advances the sequence once on acceptance, and the sequence
// is NOT advanced for the rejected attempt.
#[tokio::test]
async fn closed_gate_does_not_accept_gap() {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("test_db").await.unwrap();
    db.add_repo(
        "test_db",
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users")),
    )
    .await
    .unwrap();
    let rx = db
        .subscribe_changelog("test_db", "main")
        .await
        .unwrap()
        .unwrap();
    let gate = rx.delivery_gate();
    drop(rx);

    let sink = Arc::new(RejectGap(AtomicUsize::new(0)));
    let push: Arc<dyn PushSink> = sink.clone();
    let seq = AtomicU64::new(0);
    let slow = AtomicBool::new(false);
    assert!(!crate::subscriptions::push::push_journal_gap(&gate, &push, 1, &seq, &slow, 10,).await);
    assert_eq!(sink.0.load(Ordering::Relaxed), 0);
    assert_eq!(seq.load(Ordering::Relaxed), 0);
}

#[tokio::test(start_paused = true)]
async fn rejected_gap_is_not_reported_as_accepted() {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("test_db").await.unwrap();
    db.add_repo(
        "test_db",
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users")),
    )
    .await
    .unwrap();
    let rx = db
        .subscribe_changelog("test_db", "main")
        .await
        .unwrap()
        .unwrap();
    let sink = Arc::new(RejectGap(AtomicUsize::new(0)));
    let push: Arc<dyn PushSink> = sink.clone();
    let seq = AtomicU64::new(0);
    let slow = AtomicBool::new(false);
    assert!(
        !crate::subscriptions::push::push_journal_gap(
            &rx.delivery_gate(),
            &push,
            1,
            &seq,
            &slow,
            10,
        )
        .await
    );
    assert!(slow.load(Ordering::Relaxed));
    assert_eq!(seq.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn journal_gap_retries_once_and_advances_sequence() {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("test_db").await.unwrap();
    db.add_repo(
        "test_db",
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users")),
    )
    .await
    .unwrap();
    let rx = db
        .subscribe_changelog("test_db", "main")
        .await
        .unwrap()
        .unwrap();
    let sink = Arc::new(RetryGap(AtomicUsize::new(0)));
    let push: Arc<dyn PushSink> = sink.clone();
    let seq = AtomicU64::new(0);
    let slow = AtomicBool::new(false);
    assert!(
        crate::subscriptions::push::push_journal_gap(
            &rx.delivery_gate(),
            &push,
            1,
            &seq,
            &slow,
            10,
        )
        .await
    );
    assert_eq!(seq.load(Ordering::Relaxed), 1);
    assert_eq!(sink.0.load(Ordering::Relaxed), 2);
}
