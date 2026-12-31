//! #2822 — a direct write publishes its version last, also when a posting
//! failed.

use std::pin::pin;
use std::sync::Arc;

use futures::poll;
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_tx::predicate_set::PredicateDep;

use super::support::{LateAnswerStore, ScoreTable};
use crate::support::test_seams::write_barrier_hooks::DirectWritePostingsPauseHook;

async fn scores() -> ScoreTable {
    ScoreTable::new(Arc::new(InMemoryStore::new())).await
}

/// Red in the old order: the version was visible in each pause.
#[tokio::test]
async fn insert_set_and_delete_publish_only_after_their_postings() {
    let scores = scores().await;
    let gate = &scores.gate;

    let pause = scores.pause_next_write();
    let (table, row) = (scores.table.clone(), scores.row(1));
    let insert = tokio::spawn(async move { table.insert(&row).await });
    pause.wait_until_parked().await;
    assert_eq!(gate.visible_floor(), 0, "insert is still deferred");
    pause.release();
    let id = insert.await.unwrap().unwrap();
    assert_eq!(gate.visible_floor(), 1, "insert publishes after postings");

    let pause = scores.pause_next_write();
    let (table, row) = (scores.table.clone(), scores.row(2));
    let set = tokio::spawn(async move { table.set(id, &row).await });
    pause.wait_until_parked().await;
    assert_eq!(gate.visible_floor(), 1, "set is still deferred");
    pause.release();
    assert!(!set.await.unwrap().unwrap());
    assert_eq!(gate.visible_floor(), 2, "set publishes after postings");

    let pause = scores.pause_next_write();
    let table = scores.table.clone();
    let delete = tokio::spawn(async move { table.delete(id).await });
    pause.wait_until_parked().await;
    assert_eq!(gate.visible_floor(), 2, "delete is still deferred");
    pause.release();
    assert!(delete.await.unwrap().unwrap());
    assert_eq!(gate.visible_floor(), 3, "delete publishes after postings");
}

/// Whoever finds a posting of a direct write finds its footprint, too.
///
/// Red while the footprint was recorded after the postings: the write stood
/// here with its posting and without a footprint.
#[tokio::test]
async fn the_footprint_is_recorded_before_the_first_posting() {
    let scores = scores().await;
    let (table, gate) = (&scores.table, &scores.gate);
    let reader = gate.open_snapshot_serializable().await;
    let pause = Arc::new(DirectWritePostingsPauseHook::after_footprint());
    table.set_direct_write_postings_pause_hook(Some(Arc::clone(&pause)));

    let (writer, row) = (table.clone(), scores.row(9));
    let insert = tokio::spawn(async move { writer.insert(&row).await });
    pause.wait_until_parked().await;
    assert!(scores.posted(9).await.is_empty(), "no posting yet");
    assert!(gate.predicate_conflicts(&scores.range(9, 10), reader.version()));
    assert!(!gate.predicate_conflicts(&scores.range(10, 20), reader.version()));

    pause.release();
    let id = insert.await.unwrap().unwrap();
    assert_eq!(scores.posted(9).await, [id]);
}

/// A posting that fails: the row is visible, the caller gets the error, the
/// footprint names the planned index key, and the repository goes on.
///
/// Red with a footprint built from the postings that landed: it marked only
/// the table, so a transaction that had read the index range committed.
#[tokio::test]
async fn a_failed_posting_publishes_the_row_and_its_whole_footprint() {
    let scores = scores().await;
    let (table, gate) = (&scores.table, &scores.gate);
    let id = scores.insert(8).await;
    let pause = scores.pause_next_write();
    let reader = gate.open_snapshot_serializable().await;
    pause.fail_next_posting();

    let (writer, row) = (table.clone(), scores.row(9));
    let set = tokio::spawn(async move { writer.set(id, &row).await });
    pause.wait_until_parked().await;
    assert_eq!(gate.visible_floor(), 1, "set is deferred before postings");
    pause.release();
    let result = set.await.unwrap();
    table.set_direct_write_postings_pause_hook(None);
    assert!(
        matches!(&result, Err(DbError::Internal(message)) if message == "injected direct posting failure"),
        "{result:?}"
    );

    assert_eq!(gate.visible_floor(), 2, "the failure strands no version");
    assert_eq!(table.get(id).await.unwrap(), scores.row(9));
    let table_token = table.table_token();
    let snapshot = reader.version();
    assert!(gate.predicate_conflicts(&PredicateDep::TableScan { table_token }, snapshot));
    assert!(gate.predicate_conflicts(&scores.range(9, 10), snapshot));
    assert!(!gate.predicate_conflicts(&scores.range(100, 200), snapshot));

    // Writes go on, and the repair completes the postings.
    let next = scores.insert(10).await;
    assert_eq!(table.get(next).await.unwrap(), scores.row(10));
    table.repair().await.unwrap();
    assert_eq!(scores.posted(9).await, [id]);
    assert!(scores.posted(8).await.is_empty());
}

#[tokio::test]
async fn a_write_whose_caller_leaves_between_its_halves_ends_whole() {
    let scores = scores().await;
    let gate = &scores.gate;
    let pause = scores.pause_next_write();
    let (table, row) = (scores.table.clone(), scores.row(7));
    let caller = tokio::spawn(async move { table.insert(&row).await });

    pause.wait_until_parked().await;
    assert_eq!(
        gate.visible_floor(),
        0,
        "the write is deferred while paused"
    );
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    assert_eq!(gate.visible_floor(), 0, "cancellation publishes nothing");

    pause.release();
    gate.await_visible(1).await;
    assert_eq!(gate.visible_floor(), 1);
    assert_eq!(scores.posted(7).await.len(), 1);
}

/// A write takes one reference to its table, not a clone with dozens of them.
#[tokio::test]
async fn the_writes_of_one_handle_share_one_clone() {
    let scores = scores().await;
    let shared = scores.table.shared_handle();
    assert!(Arc::ptr_eq(&shared, &scores.table.shared_handle()));
    // A handle that is changed afterwards does not write through the old one.
    let changed = scores
        .table
        .clone()
        .with_changefeed(Arc::clone(&scores.gate));
    assert!(!Arc::ptr_eq(&shared, &changed.shared_handle()));
}

/// While a write is under way it holds the shared handle itself.
///
/// Red if a write clones its table: the handle has no owner besides the table
/// and this test then.
#[tokio::test]
async fn a_write_under_way_holds_the_shared_handle() {
    let scores = scores().await;
    let table = &scores.table;
    let id = scores.insert(1).await;
    let shared = table.shared_handle();
    let idle = Arc::strong_count(&shared);
    let pause = scores.pause_next_write();
    let (new, changed) = (scores.row(2), scores.row(3));

    // Polled here and not spawned: a task needs a handle of its own.
    let mut insert = pin!(table.insert(&new));
    assert!(poll!(insert.as_mut()).is_pending());
    assert_eq!(Arc::strong_count(&shared), idle + 1, "insert");
    pause.release();
    insert.await.unwrap();

    let mut set = pin!(table.set(id, &changed));
    assert!(poll!(set.as_mut()).is_pending());
    assert_eq!(Arc::strong_count(&shared), idle + 1, "set");
    pause.release();
    set.await.unwrap();

    let mut delete = pin!(table.delete(id));
    assert!(poll!(delete.as_mut()).is_pending());
    assert_eq!(Arc::strong_count(&shared), idle + 1, "delete");
    pause.release();
    assert!(delete.await.unwrap());
    assert_eq!(Arc::strong_count(&shared), idle);
}

/// The same for a batch, stopped in its append.
#[tokio::test]
async fn a_batch_under_way_holds_the_shared_handle() {
    let history = Arc::new(LateAnswerStore::default());
    let scores = ScoreTable::new(Arc::clone(&history) as Arc<dyn Store>).await;
    let table = &scores.table;
    let shared = table.shared_handle();
    let idle = Arc::strong_count(&shared);
    let rows = [scores.row(1), scores.row(2)];

    history.hold_next_append();
    let mut batch = pin!(table.insert_many(&rows));
    assert!(poll!(batch.as_mut()).is_pending());
    assert_eq!(Arc::strong_count(&shared), idle + 1);
    history.answer.notify_one();
    assert_eq!(batch.await.unwrap().len(), 2);
    assert_eq!(Arc::strong_count(&shared), idle);
}
