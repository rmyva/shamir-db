//! A direct writer must queue before the older transaction reserves its delta.

use std::future::Future;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::task::Poll;

use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_tx::{CommitVisibility, IsolationLevel};

use super::promote_order_tests::{
    as_vector, distance_of, field_id, hits_contain, join_tail, restarted_backend, vec_record,
    vector_index_op, within,
};
use crate::repo::repo_instance::RepoInstance;
use crate::repo::repo_types::BoxRepo;
use crate::table::TableConfig;
use crate::tx::commit_phases::TEST_PRE_VECTOR_DELTA;
use crate::tx::tx_outcome::MaterializationState;

#[tokio::test]
async fn direct_set_and_delete_queue_before_delta_reservation() {
    for async_index in [false, true] {
        for delete in [false, true] {
            within(race(async_index, delete)).await;
        }
    }
}

async fn race(async_index: bool, delete: bool) {
    let repo = RepoInstance::new(
        "direct_delta_window".into(),
        BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
        Vec::new(),
    );
    repo.add_table_for_test(TableConfig::new("vecs"));
    let table = repo.get_table("vecs").await.unwrap();
    let embedding = field_id(&table, "embedding").await;
    table
        .create_index_v2(&vector_index_op("vecs", "vec_idx", embedding))
        .await
        .unwrap();
    let backends = table.index2_registry().all_backends().await;
    let backend = as_vector(&backends);
    let seed = [1.0, 0.0, 0.0];
    let stale = [0.0, 1.0, 0.0];
    let latest = [0.0, 0.0, 1.0];
    let rid = table.insert(&vec_record(embedding, &seed)).await.unwrap();
    let control = table.insert(&vec_record(embedding, &seed)).await.unwrap();
    let info = table.info_store_for_test();
    backend.snapshot_now(&info).await.unwrap();
    let prefix = backend.applied_prefix();

    let (mut tx, _snapshot) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    if async_index {
        tx.set_visibility(CommitVisibility::AsyncIndex);
    }
    table
        .update_tx(rid, &vec_record(embedding, &stale), Some(&mut tx))
        .await
        .unwrap();
    assert!(tx.write_set.contains_key(&table.table_token()));
    let (_, hook) = TEST_PRE_VECTOR_DELTA.get_or_init(|| {
        (
            "direct_delta_window",
            crate::tx::commit_phases::PreVisibilityPublishHook::new(),
        )
    });
    hook.armed.store(true, Ordering::Release);
    let owner = repo.clone();
    let commit = tokio::spawn(async move { owner.commit_tx(tx).await });
    hook.reached.notified().await;

    let locks = table
        .row_commit_locks()
        .of_rows([rid.as_bytes().as_slice()].into_iter());
    let stripe = &locks[0];
    assert!(
        stripe.try_lock().is_err(),
        "row released before reservation"
    );
    let owners = Arc::strong_count(stripe);
    let row = vec_record(embedding, &latest);
    let mut direct = std::pin::pin!(async {
        if delete {
            assert!(table.delete(rid).await.unwrap());
        } else {
            assert!(!table.set(rid, &row).await.unwrap());
        }
    });
    // Pending alone could mean unrelated I/O. Only wait_for_row keeps an
    // extra owned stripe reference across Pending while the tx holds it.
    std::future::poll_fn(|cx| {
        assert!(direct.as_mut().poll(cx).is_pending());
        if Arc::strong_count(stripe) > owners {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
    hook.resume.notify_one();
    direct.await;
    let mut outcome = commit.await.unwrap().unwrap();
    assert_eq!(outcome.materialization, MaterializationState::Complete);
    join_tail(&mut outcome).await;
    assert_eq!(backend.applied_prefix(), prefix + 2);
    if delete {
        assert!(matches!(table.get(rid).await, Err(DbError::NotFound(_))));
    } else {
        assert_eq!(table.get(rid).await.unwrap(), row);
    }
    let reopened = restarted_backend(backend, embedding, &info, table.data_store_for_test()).await;
    for graph in [backend, &reopened] {
        assert!(distance_of(graph, &seed, &control).await < 0.1);
        if delete {
            assert!(!hits_contain(graph, &stale, &rid).await);
        } else {
            assert!(distance_of(graph, &latest, &rid).await < 0.1);
            assert!(distance_of(graph, &stale, &rid).await > 0.9);
        }
    }
}

#[tokio::test]
async fn vector_only_staging_is_rejected_without_staged_row() {
    for deletion in [false, true] {
        let repo = RepoInstance::new(
            "vector_only_rejected".into(),
            BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
            Vec::new(),
        );
        repo.add_table_for_test(TableConfig::new("vecs"));
        let table = repo.get_table("vecs").await.unwrap();
        let embedding = field_id(&table, "embedding").await;
        table
            .create_index_v2(&vector_index_op("vecs", "vec_idx", embedding))
            .await
            .unwrap();
        let rid = table
            .insert(&vec_record(embedding, &[1.0, 0.0, 0.0]))
            .await
            .unwrap();

        let (mut tx, _snapshot) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
        if deletion {
            tx.stage_vector_delete(table.table_token(), rid);
        } else {
            tx.stage_vector(table.table_token(), rid, vec![0.0, 1.0, 0.0]);
        }
        assert!(tx.write_set.is_empty());
        assert!(matches!(
            repo.commit_tx(tx).await,
            Err(crate::tx::commit::TxError::Storage(DbError::Validation(_)))
        ));
        assert_eq!(
            table.get(rid).await.unwrap(),
            vec_record(embedding, &[1.0, 0.0, 0.0])
        );
    }
}

#[tokio::test]
async fn valid_staged_row_and_vector_sidecar_commits() {
    let repo = RepoInstance::new(
        "vector_sidecar_valid".into(),
        BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
        Vec::new(),
    );
    repo.add_table_for_test(TableConfig::new("vecs"));
    let table = repo.get_table("vecs").await.unwrap();
    let embedding = field_id(&table, "embedding").await;
    table
        .create_index_v2(&vector_index_op("vecs", "vec_idx", embedding))
        .await
        .unwrap();
    let backends = table.index2_registry().all_backends().await;
    let backend = as_vector(&backends);
    let old = vec_record(embedding, &[1.0, 0.0, 0.0]);
    let rid = table.insert(&old).await.unwrap();

    let (mut tx, _snapshot) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let new = vec_record(embedding, &[0.0, 1.0, 0.0]);
    table.update_tx(rid, &new, Some(&mut tx)).await.unwrap();
    assert!(tx.write_set.contains_key(&table.table_token()));
    let mut outcome = repo.commit_tx(tx).await.unwrap();
    super::promote_order_tests::join_tail(&mut outcome).await;
    assert_eq!(outcome.materialization, MaterializationState::Complete);
    assert_eq!(table.get(rid).await.unwrap(), new);
    assert_eq!(backend.applied_prefix(), 2);
    assert!(distance_of(backend, &[0.0, 1.0, 0.0], &rid).await < 0.1);

    // Keep an explicit delete regression as a row-backed operation.
    let (mut tx, _snapshot) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    assert!(table.delete_tx(rid, Some(&mut tx)).await.unwrap());
    let mut outcome = repo.commit_tx(tx).await.unwrap();
    super::promote_order_tests::join_tail(&mut outcome).await;
    assert_eq!(outcome.materialization, MaterializationState::Complete);
    assert!(matches!(table.get(rid).await, Err(DbError::NotFound(_))));
    assert!(!hits_contain(backend, &[0.0, 1.0, 0.0], &rid).await);
}
