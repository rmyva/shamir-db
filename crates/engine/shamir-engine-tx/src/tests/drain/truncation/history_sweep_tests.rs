//! Old row versions go while the repository runs.

use std::sync::Arc;

use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_tx::IsolationLevel;
use shamir_types::types::value::InnerValue;

use crate::repo::{BoxRepo, RepoInstance};
use crate::table::TableConfig;
use crate::tx::drain::sweep::history_sweep::HistorySweep;

#[tokio::test]
async fn versions_left_by_transactions_are_removed() {
    let repo = RepoInstance::new(
        "sweep".into(),
        BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
        Vec::new(),
    );
    repo.add_table_for_test(TableConfig::new("t"));
    let table = repo.get_table("t").await.unwrap();
    let versions = table.mvcc_store().unwrap();
    versions.set_test_now(1);

    let (mut tx, snapshot) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let id = table
        .insert_tx(&InnerValue::Int(0), Some(&mut tx))
        .await
        .unwrap();
    repo.commit_tx(tx).await.unwrap();
    drop(snapshot);
    for value in 1..=5 {
        let (mut tx, _snapshot) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
        table
            .update_tx(id, &InnerValue::Int(value), Some(&mut tx))
            .await
            .unwrap();
        repo.commit_tx(tx).await.unwrap();
    }
    repo.drainer().drain_all(&repo.core).await.unwrap();
    assert_eq!(versions.history_of(id.as_bytes()).await.unwrap().len(), 6);

    versions.set_test_now(40_000);
    HistorySweep::default().run_slice(&repo.core).await;
    assert_eq!(versions.history_of(id.as_bytes()).await.unwrap().len(), 1);
    assert_eq!(table.get(id).await.unwrap(), InnerValue::Int(5));
    let metrics = repo.core.tx_metrics().snapshot();
    assert!(metrics.gc_runs >= 1, "{metrics:?}");
    assert!(metrics.gc_entries_deleted >= 5, "{metrics:?}");
}

#[tokio::test]
async fn the_commit_log_does_not_grow_with_the_commits() {
    let repo = RepoInstance::new(
        "sweep_log".into(),
        BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
        Vec::new(),
    );
    repo.add_table_for_test(TableConfig::new("t"));
    let table = repo.get_table("t").await.unwrap();
    for value in 0..20 {
        let (mut tx, _snapshot) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
        table
            .insert_tx(&InnerValue::Int(value), Some(&mut tx))
            .await
            .unwrap();
        repo.commit_tx(tx).await.unwrap();
    }

    HistorySweep::default().run_slice(&repo.core).await;
    assert_eq!(repo.tx_gate().await.unwrap().commit_log_len(), 0);
}

/// #2615 — a reader that still validates keeps the records above its snapshot;
/// they go with the round after it ends.
#[tokio::test]
async fn the_commit_log_keeps_what_a_live_snapshot_still_validates_against() {
    let repo = RepoInstance::new(
        "sweep_log_held".into(),
        BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
        Vec::new(),
    );
    repo.add_table_for_test(TableConfig::new("t"));
    let table = repo.get_table("t").await.unwrap();
    let (reader, reader_snapshot) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    for value in 0..20 {
        let (mut tx, _snapshot) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
        table
            .insert_tx(&InnerValue::Int(value), Some(&mut tx))
            .await
            .unwrap();
        repo.commit_tx(tx).await.unwrap();
    }

    HistorySweep::default().run_slice(&repo.core).await;
    let kept = repo.tx_gate().await.unwrap().commit_log_len();
    assert!(kept >= 20, "the reader needs every record above it: {kept}");

    drop(reader);
    drop(reader_snapshot);
    HistorySweep::default().run_slice(&repo.core).await;
    assert_eq!(repo.tx_gate().await.unwrap().commit_log_len(), 0);
}
