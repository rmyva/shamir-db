//! A direct write between the publication of a commit and its graph change.

use shamir_storage::error::DbError;
use shamir_tx::IsolationLevel;
use shamir_types::types::common::new_map_wc;
use shamir_types::types::value::InnerValue;

use super::promote_order_tests::{
    as_vector, distance_of, field_id, hits_contain, join_tail, make_repo, park_hook,
    restarted_backend, vec_record, vector_index_op, within,
};
use crate::table::TableConfig;
use crate::tx::tx_outcome::MaterializationState;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn direct_set_after_release_wins_over_parked_promote() {
    direct_after_release(false, Some(true)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn direct_delete_after_release_prevents_resurrection() {
    direct_after_release(false, None).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn direct_reinsert_after_parked_delete() {
    // The reinsert without a vector guards the count of chunks only: the graph
    // half of it holds with or without the look at the row.
    direct_after_release(true, Some(true)).await;
    direct_after_release(true, Some(false)).await;
}

// None deletes, Some sets a row with or without an embedding.
async fn direct_after_release(tx_delete: bool, set_vector: Option<bool>) {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("vecs"));
    let tbl = within(repo.get_table("vecs")).await.unwrap();
    let emb = within(field_id(&tbl, "embedding")).await;
    within(tbl.create_index_v2(&vector_index_op("vecs", "vec_idx", emb)))
        .await
        .unwrap();
    let backends = within(tbl.index2_registry().all_backends()).await;
    let backend = as_vector(&backends);
    let old = [0.0, 1.0, 0.0];
    let new = [0.0, 0.0, 1.0];
    let control = [1.0, 0.0, 0.0];
    let seed = within(tbl.insert(&vec_record(emb, &old))).await.unwrap();
    let info = tbl.info_store_for_test();
    within(backend.snapshot_now(&info)).await.unwrap();
    let prefix = backend.applied_prefix();
    let (mut tx, _pin) = within(repo.begin_tx(IsolationLevel::Snapshot))
        .await
        .unwrap();
    let rid = if tx_delete {
        within(tbl.delete_tx(seed, Some(&mut tx))).await.unwrap();
        seed
    } else {
        within(tbl.insert_tx(&vec_record(emb, &old), Some(&mut tx)))
            .await
            .unwrap()
    };
    let other = within(tbl.insert_tx(&vec_record(emb, &control), Some(&mut tx)))
        .await
        .unwrap();
    let park = park_hook();
    repo.core.journal_publish_hook.store(Some(park.clone()));
    let repo_a = repo.clone();
    let commit = tokio::spawn(async move { repo_a.commit_tx(tx).await });
    within(park.reached.notified()).await;
    // The direct write finishes before the older promote can run.
    let replacement = set_vector.map(|has_vector| {
        if has_vector {
            vec_record(emb, &new)
        } else {
            InnerValue::Map(new_map_wc(0))
        }
    });
    if let Some(row) = &replacement {
        assert_eq!(within(tbl.set(rid, row)).await.unwrap(), tx_delete);
    } else {
        assert!(within(tbl.delete(rid)).await.unwrap());
    }
    assert_eq!(backend.applied_prefix(), prefix);
    park.resume.notify_one();
    let mut outcome = within(commit).await.unwrap().unwrap();
    assert_eq!(outcome.materialization, MaterializationState::Complete);
    join_tail(&mut outcome).await;
    let expected_prefix = if tx_delete && set_vector == Some(false) {
        prefix + 1
    } else {
        prefix + 2
    };
    assert_eq!(
        backend.applied_prefix(),
        expected_prefix,
        "tx vector chunk plus any direct vector mutation are acked once"
    );
    if let Some(row) = replacement {
        assert_eq!(within(tbl.get(rid)).await.unwrap(), row);
    } else {
        assert!(matches!(
            within(tbl.get(rid)).await,
            Err(DbError::NotFound(_))
        ));
    }
    let reopened = within(restarted_backend(
        backend,
        emb,
        &info,
        tbl.data_store_for_test(),
    ))
    .await;
    for graph in [backend, &reopened] {
        assert!(within(distance_of(graph, &control, &other)).await < 0.1);
        if set_vector != Some(true) {
            assert!(!within(hits_contain(graph, &old, &rid)).await);
        } else {
            assert!(within(distance_of(graph, &new, &rid)).await < 0.1);
            assert!(within(distance_of(graph, &old, &rid)).await > 0.9);
        }
    }
}
