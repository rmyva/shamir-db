use std::sync::Arc;

use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_tx::{MvccStore, PredicateDep, RepoTxGate};
use shamir_types::types::common::new_map;
use shamir_types::types::value::InnerValue;

use crate::support::test_seams::write_barrier_hooks::DirectWritePostingsPauseHook;
use crate::TableManager;

async fn mvcc_table() -> (TableManager, Arc<RepoTxGate>) {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let gate = Arc::new(RepoTxGate::fresh());
    let mvcc = Arc::new(MvccStore::new(history, Arc::clone(&gate)));
    let table = TableManager::create("direct-write-test".into(), data, info)
        .await
        .unwrap()
        .with_mvcc_store(mvcc)
        .with_changefeed(Arc::clone(&gate));
    (table, gate)
}

fn pause(table: &TableManager) -> Arc<DirectWritePostingsPauseHook> {
    let hook = Arc::new(DirectWritePostingsPauseHook::default());
    table.set_direct_write_postings_pause_hook(Some(Arc::clone(&hook)));
    hook
}

#[tokio::test]
async fn direct_insert_set_and_delete_publish_only_after_postings() {
    let (table, gate) = mvcc_table().await;

    let insert_pause = pause(&table);
    let inserting_table = table.clone();
    let insert = tokio::spawn(async move { inserting_table.insert(&InnerValue::Int(1)).await });
    insert_pause.wait_until_parked().await;
    assert_eq!(gate.visible_floor(), 0, "insert is still deferred");
    insert_pause.release();
    let id = insert.await.unwrap().unwrap();
    assert_eq!(gate.visible_floor(), 1, "insert publishes after postings");

    let set_pause = pause(&table);
    let setting_table = table.clone();
    let set = tokio::spawn(async move { setting_table.set(id, &InnerValue::Int(2)).await });
    set_pause.wait_until_parked().await;
    assert_eq!(gate.visible_floor(), 1, "set is still deferred");
    set_pause.release();
    set.await.unwrap().unwrap();
    assert_eq!(gate.visible_floor(), 2, "set publishes after postings");

    let delete_pause = pause(&table);
    let deleting_table = table.clone();
    let delete = tokio::spawn(async move { deleting_table.delete(id).await });
    delete_pause.wait_until_parked().await;
    assert_eq!(gate.visible_floor(), 2, "delete is still deferred");
    delete_pause.release();
    assert!(delete.await.unwrap().unwrap());
    assert_eq!(gate.visible_floor(), 3, "delete publishes after postings");
}

#[tokio::test]
async fn posting_failure_records_coarse_ssi_and_publishes_then_returns_error() {
    let (table, gate) = mvcc_table().await;
    let n = table
        .interner()
        .get()
        .await
        .unwrap()
        .touch_ind("n")
        .unwrap()
        .into_key();
    table.interner().persist().await.unwrap();
    table.create_index("n_idx", &["n"]).await.unwrap();
    let row = |value| {
        let mut map = new_map();
        map.insert(n.clone(), InnerValue::Int(value));
        InnerValue::Map(map)
    };
    let id = table.insert(&row(8)).await.unwrap();
    let hook = pause(&table);
    let serializable = gate.open_snapshot_serializable().await;
    hook.fail_next_posting();

    let setting_table = table.clone();
    let new_row = row(9);
    let set = tokio::spawn(async move { setting_table.set(id, &new_row).await });
    hook.wait_until_parked().await;
    assert_eq!(
        gate.visible_floor(),
        1,
        "set remains deferred before postings"
    );
    hook.release();
    let result = set.await.unwrap();
    table.set_direct_write_postings_pause_hook(None);
    assert!(
        matches!(result, Err(DbError::Internal(message)) if message == "injected direct posting failure")
    );
    assert_eq!(
        gate.visible_floor(),
        2,
        "metadata failure does not strand visibility"
    );
    assert!(gate.predicate_conflicts(
        &PredicateDep::TableScan {
            table_token: table.table_token(),
        },
        serializable.version(),
    ));
    assert_eq!(
        table.get(id).await.unwrap(),
        row(9),
        "postings error leaves the successful MVCC row visible"
    );
    let next_id = table.insert(&row(10)).await.unwrap();
    assert_eq!(table.get(next_id).await.unwrap(), row(10));
    let snapshot = gate.open_snapshot().await;
    assert_eq!(
        snapshot.version(),
        3,
        "new snapshot includes the later insert"
    );
}

#[tokio::test]
async fn cancelling_direct_write_caller_does_not_cancel_owned_completion() {
    let (table, gate) = mvcc_table().await;
    let hook = pause(&table);
    let caller_table = table.clone();
    let caller = tokio::spawn(async move { caller_table.insert(&InnerValue::Int(7)).await });

    hook.wait_until_parked().await;
    assert_eq!(
        gate.visible_floor(),
        0,
        "write remains deferred while paused"
    );
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    assert_eq!(
        gate.visible_floor(),
        0,
        "caller cancellation did not publish early"
    );

    hook.release();
    gate.await_visible(1).await;
    assert_eq!(
        gate.visible_floor(),
        1,
        "owned completion publishes after resume"
    );
}
