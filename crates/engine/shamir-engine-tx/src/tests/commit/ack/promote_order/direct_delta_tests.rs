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

#[derive(Clone, Copy)]
enum Staging {
    Update,
    VectorOnly,
    DeleteOnly,
}

#[tokio::test]
async fn direct_set_and_delete_queue_before_delta_reservation() {
    for async_index in [false, true] {
        for delete in [false, true] {
            for staging in [Staging::Update, Staging::VectorOnly, Staging::DeleteOnly] {
                within(race(async_index, delete, staging)).await;
            }
        }
    }
}

async fn race(async_index: bool, delete: bool, staging: Staging) {
    let repo = RepoInstance::new(
        "direct_delta_window".into(),
        BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
        Vec::new(),
    );
    repo.add_table_for_test(TableConfig::new("vecs"));
    let tbl = repo.get_table("vecs").await.unwrap();
    let emb = field_id(&tbl, "embedding").await;
    tbl.create_index_v2(&vector_index_op("vecs", "vec_idx", emb))
        .await
        .unwrap();
    let backends = tbl.index2_registry().all_backends().await;
    let backend = as_vector(&backends);
    let seed = [1.0, 0.0, 0.0];
    let stale = [0.0, 1.0, 0.0];
    let latest = [0.0, 0.0, 1.0];
    let rid = tbl.insert(&vec_record(emb, &seed)).await.unwrap();
    let control = tbl.insert(&vec_record(emb, &seed)).await.unwrap();
    let info = tbl.info_store_for_test();
    backend.snapshot_now(&info).await.unwrap();
    let prefix = backend.applied_prefix();

    let (mut tx, _pin) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    if async_index {
        tx.set_visibility(CommitVisibility::AsyncIndex);
    }
    match staging {
        Staging::Update => {
            tbl.update_tx(rid, &vec_record(emb, &stale), Some(&mut tx))
                .await
                .unwrap();
        }
        Staging::VectorOnly => {
            tx.stage_vector(tbl.table_token(), rid, stale.map(|v| v as f32).to_vec());
        }
        Staging::DeleteOnly => tx.stage_vector_delete(tbl.table_token(), rid),
    }
    if !matches!(staging, Staging::Update) {
        assert!(tx.write_set.is_empty());
        assert!(!tx.is_empty());
    }
    let (_, hook) =
        TEST_PRE_VECTOR_DELTA.get_or_init(|| ("direct_delta_window", Default::default()));
    hook.armed.store(true, Ordering::Release);
    let owner = repo.clone();
    let commit = tokio::spawn(async move { owner.commit_tx(tx).await });
    hook.reached.notified().await;

    let locks = tbl
        .row_commit_locks()
        .of_rows([rid.as_bytes().as_slice()].into_iter());
    let stripe = &locks[0];
    assert!(
        stripe.try_lock().is_err(),
        "row released before reservation"
    );
    let owners = Arc::strong_count(stripe);
    let row = vec_record(emb, &latest);
    let mut direct = std::pin::pin!(async {
        if delete {
            assert!(tbl.delete(rid).await.unwrap());
        } else {
            assert!(!tbl.set(rid, &row).await.unwrap());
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
        assert!(matches!(tbl.get(rid).await, Err(DbError::NotFound(_))));
    } else {
        assert_eq!(tbl.get(rid).await.unwrap(), row);
    }
    let reopened = restarted_backend(backend, emb, &info, tbl.data_store_for_test()).await;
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
