//! #2836 — two writes of one row that overlap: the first waits on its way to
//! the history log, with the version of the row raised and the old value still
//! there.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;

use futures::poll;
use shamir_storage::types::Store;
use shamir_tx::{IsolationLevel, TxContext};
use shamir_types::types::record_id::RecordId;

use crate::tests::write::direct_writes::{LateAnswerStore, ScoreTable};

async fn scores() -> (Arc<LateAnswerStore>, ScoreTable) {
    let history = Arc::new(LateAnswerStore::default());
    let scores = ScoreTable::new(Arc::clone(&history) as Arc<dyn Store>).await;
    (history, scores)
}

/// Start `second` while the first write waits, then let the first one go.
/// Without the lock of the row `second` runs to its end at the first poll.
async fn beside<T>(history: &LateAnswerStore, second: impl Future<Output = T>) -> T {
    let mut second = pin!(second);
    let early = poll!(second.as_mut());
    history.answer.notify_one();
    match early {
        Poll::Ready(done) => done,
        Poll::Pending => second.await,
    }
}

/// Red without the lock of the row: the second delete found the row the first
/// one was removing, and the count lost two.
#[tokio::test]
async fn two_deletes_of_a_row_count_it_once() {
    let (history, scores) = scores().await;
    let table = &scores.table;
    let id = scores.insert(8).await;
    scores.insert(9).await;
    assert_eq!(table.count().await.unwrap(), 2);

    history.hold_next_append();
    let writer = table.clone();
    let first = tokio::spawn(async move { writer.delete(id).await });
    history.wait_until_appending().await;
    let second = beside(&history, table.delete_unacknowledged(id)).await;
    assert!(first.await.unwrap().unwrap());

    assert_eq!(second.unwrap(), (false, 0), "there is no row any more");
    assert_eq!(table.count().await.unwrap(), 1);
}

/// Red without the lock of the row: both sets took the entry of 10 away and
/// each left its own, so the index had the row under 20 and 30.
#[tokio::test]
async fn two_sets_of_a_row_leave_the_entry_of_the_last() {
    let (history, scores) = scores().await;
    let table = &scores.table;
    let id = scores.insert(10).await;

    history.hold_next_append();
    let (writer, row) = (table.clone(), scores.row(20));
    let first = tokio::spawn(async move { writer.set(id, &row).await });
    history.wait_until_appending().await;
    let row = scores.row(30);
    let second = beside(&history, table.set_unacknowledged(id, &row)).await;
    assert!(!first.await.unwrap().unwrap(), "the row was there");
    assert!(!second.unwrap().0, "the row was there");

    assert_eq!(table.get(id).await.unwrap(), scores.row(30));
    assert_eq!(scores.posted(30).await, [id]);
    for gone in [10, 20] {
        assert!(scores.posted(gone).await.is_empty(), "{gone}");
    }
    let report = table.verify().await.unwrap();
    assert!(report.is_healthy(), "{report:?}");
}

/// The version a single UPDATE takes the row in, asked while a direct set of
/// the row waits. Its commit is refused when the row is in a later one.
async fn version_read_beside_a_set(scores: &ScoreTable, id: RecordId) -> u64 {
    let (table, gate) = (&scores.table, &scores.gate);
    let pin = gate.open_snapshot().await;
    let mut tx = TxContext::new(
        gate.fresh_tx_id(),
        1,
        pin.version(),
        IsolationLevel::Snapshot,
    );
    tx.set_implicit(true);
    let old = scores.row(10).to_bytes().unwrap();
    let rows = table
        .with_newest_rows(vec![(id, old.clone())], |_| true, &tx)
        .await
        .unwrap();
    assert_eq!(rows, [(id, old)], "the new value is not there yet");
    assert!(tx.rows_are_guarded());
    tx.row_read_version(table.table_token(), id)
}

/// Red while the UPDATE noted the version of the row and not that of the bytes
/// it had: its commit saw no change and undid the set, though both succeeded.
#[tokio::test]
async fn an_update_beside_a_set_is_refused() {
    let (history, scores) = scores().await;
    let table = &scores.table;
    let id = scores.insert(10).await;

    history.hold_next_append();
    let (writer, row) = (table.clone(), scores.row(20));
    let set = tokio::spawn(async move { writer.set(id, &row).await });
    history.wait_until_appending().await;
    let read = version_read_beside_a_set(&scores, id).await;
    history.answer.notify_one();
    set.await.unwrap().unwrap();

    let versions = table.mvcc_store_ref().unwrap();
    assert!(versions.version_of(id.as_bytes()) > read);
}

/// Nobody wrote the row, so there is nothing to refuse the UPDATE for.
///
/// Red while the row kept the version of the append that failed.
#[tokio::test]
async fn an_update_beside_a_failed_set_is_not_refused() {
    let (history, scores) = scores().await;
    let table = &scores.table;
    let id = scores.insert(10).await;

    history.hold_next_append();
    let (writer, row) = (table.clone(), scores.row(20));
    let set = tokio::spawn(async move { writer.set(id, &row).await });
    history.wait_until_appending().await;
    let read = version_read_beside_a_set(&scores, id).await;
    history.refuse_held_append();
    assert!(set.await.unwrap().is_err());

    let versions = table.mvcc_store_ref().unwrap();
    assert!(versions.version_of(id.as_bytes()) <= read);
    assert_eq!(table.get(id).await.unwrap(), scores.row(10));
    assert_eq!(scores.posted(10).await, [id]);
}
