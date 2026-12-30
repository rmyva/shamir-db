//! #2836 — a commit broke off after its WAL frame: its guards are gone, its row
//! is not applied, and the drain applies it at a moment nobody can hold off.

use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use futures::{Stream, StreamExt};
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{KvOp, RecordKey, Store};
use shamir_types::types::record_id::RecordId;
use tokio::sync::Notify;

use crate::tests::write::direct_writes::ScoreTable;

type Rows = Pin<Box<dyn Stream<Item = Result<Vec<(RecordKey, Bytes)>, DbError>> + Send>>;

/// A history log that holds one of its next scans.
#[derive(Default)]
struct HeldScan {
    inner: InMemoryStore,
    /// Scans still to pass; the one that finds 1 is held. 0: none is.
    until_held: AtomicUsize,
    reached: Arc<Notify>,
    go: Arc<Notify>,
}

#[async_trait]
impl Store for HeldScan {
    async fn insert(&self, value: Bytes) -> DbResult<RecordKey> {
        self.inner.insert(value).await
    }
    async fn set(&self, key: RecordKey, value: Bytes) -> DbResult<bool> {
        self.inner.set(key, value).await
    }
    async fn get(&self, key: RecordKey) -> DbResult<Bytes> {
        self.inner.get(key).await
    }
    async fn remove(&self, key: RecordKey) -> DbResult<bool> {
        self.inner.remove(key).await
    }
    async fn transact(&self, ops: Vec<KvOp>) -> DbResult<()> {
        self.inner.transact(ops).await
    }
    /// Range scans come here, too: the default range is a filtered scan.
    fn iter_stream(&self, batch_size: usize) -> Rows {
        let rows = self.inner.iter_stream(batch_size);
        let left = self
            .until_held
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1));
        if left != Ok(1) {
            return rows;
        }
        let (reached, go) = (Arc::clone(&self.reached), Arc::clone(&self.go));
        let held = async move {
            reached.notify_one();
            go.notified().await;
            rows
        };
        Box::pin(futures::stream::once(held).flatten())
    }
    fn scan_prefix_stream(&self, prefix: Bytes, batch_size: usize) -> Rows {
        self.inner.scan_prefix_stream(prefix, batch_size)
    }
}

/// The version of a commit that broke off after its WAL frame.
fn break_off(scores: &ScoreTable) -> u64 {
    let mut commit = scores.gate.assign_next_version_guarded();
    commit.wal_accepted();
    let version = commit.version();
    drop(commit);
    assert_eq!(scores.gate.unreplayed_commit(), Some(version));
    version
}

/// What the drain does with it, for a commit that inserted one row.
async fn replay(scores: &ScoreTable, version: u64, score: i64) {
    let key = RecordKey::from_slice(RecordId::new().as_bytes());
    let row = scores.row(score).to_bytes().unwrap();
    let mvcc = scores.table.mvcc_store_ref().unwrap();
    mvcc.write_committed_to_history(&[KvOp::Set(key, row)], version)
        .await
        .unwrap();
    scores.table.counter().invalidate().await.unwrap();
    scores.gate.complete_orphaned_post_wal(version);
    scores.gate.mark_durable(version);
    scores.gate.forget_orphaned_post_wal(version);
    assert_eq!(scores.gate.unreplayed_commit(), None);
}

/// The scan of a count ends without the row of the commit; then the drain
/// applies it and takes the number back; then the count is stored.
///
/// Red while the count kept its number beside such a commit: the table was
/// counted as one row until the next unclean stop.
#[tokio::test]
async fn a_count_beside_a_broken_off_commit_is_not_kept() {
    let history = Arc::new(HeldScan::default());
    let scores = ScoreTable::new(Arc::clone(&history) as Arc<dyn Store>).await;
    let table = &scores.table;
    scores.insert(1).await;
    let version = break_off(&scores);
    table.counter().invalidate().await.unwrap();

    // The first scan counts, the second one asks for what a stopped process
    // left, right before the number is stored.
    history.until_held.store(2, Ordering::Release);
    let counting = table.clone();
    let mut count = tokio::spawn(async move { counting.count().await.unwrap() });
    let early = tokio::select! {
        biased;
        done = &mut count => Some(done.unwrap()),
        () = history.reached.notified() => None,
        () = tokio::time::sleep(Duration::from_secs(30)) => panic!("the count hangs"),
    };
    replay(&scores, version, 2).await;
    history.go.notify_one();
    let counted = match early {
        Some(rows) => rows,
        None => count.await.unwrap(),
    };
    assert_eq!(counted, 1, "the row was not applied yet");
    history.until_held.store(0, Ordering::Release);

    assert_eq!(table.count().await.unwrap(), 2);
    assert!(table.counter().is_exact().await.unwrap());
}

/// A table is not empty while the row of such a commit may still come.
#[tokio::test]
async fn an_empty_table_is_not_proven_empty_beside_a_broken_off_commit() {
    let scores = ScoreTable::new(Arc::new(InMemoryStore::new())).await;
    assert!(scores.table.is_proven_empty().await.unwrap());
    let version = break_off(&scores);
    assert!(!scores.table.is_proven_empty().await.unwrap());
    replay(&scores, version, 1).await;
    assert!(!scores.table.is_proven_empty().await.unwrap());
}

/// The commit breaks off after the build has waited for the others and before
/// it holds the writers out. It cannot wait there, so it refuses, with nothing
/// registered; a repetition finds the row.
///
/// Red without the second look: the index became ready without the row.
#[tokio::test]
async fn a_build_that_finds_a_broken_off_commit_changes_nothing() {
    let scores = ScoreTable::new(Arc::new(InMemoryStore::new())).await;
    let table = &scores.table;
    table.drop_sorted_index("by_score", None).await.unwrap();
    let permit = table.write_domain.admit().await.unwrap();
    let version = break_off(&scores);

    let path = ["score"];
    let regular = table.create_index_admitted("regular", &path, &permit).await;
    let unique = table
        .create_unique_index_admitted("unique", &path, &permit)
        .await;
    let sorted = table
        .create_sorted_index_with_include_admitted("sorted", &path, Vec::new(), &permit)
        .await;
    let repair = table.repair_admitted(&permit).await.map(drop);
    for (what, result) in [
        ("regular", regular),
        ("unique", unique),
        ("sorted", sorted),
        ("repair", repair),
    ] {
        assert!(
            matches!(&result, Err(DbError::ServerBusy(_))),
            "{what}: {result:?}"
        );
    }
    assert!(!table.has_any_index());
    assert!(!table.needs_write_barrier());

    replay(&scores, version, 5).await;
    table
        .create_sorted_index_with_include_admitted("sorted", &path, Vec::new(), &permit)
        .await
        .unwrap();
    let report = table.verify().await.unwrap();
    assert!(report.is_healthy(), "{report:?}");
}
