//! What a transaction stages for the vector index: only new or changed
//! vectors, and never one the index cannot take.

use shamir_storage::error::DbError;
use shamir_tx::IsolationLevel;

use crate::table::tests::read::vector::filtered_ann::shared::filtered_ann_tests::*;
use crate::table::TableConfig;

// Old code: every update staged the unchanged vector again (node + chunk).
#[tokio::test]
async fn updates_of_another_field_stage_no_vector() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("vecs"));
    let tbl = repo.get_table("vecs").await.unwrap();
    let op = vector_index_op(&tbl, 2).await;
    tbl.create_index_v2(&op).await.unwrap();
    let emb = field_id(&tbl, "embedding").await;
    let tag = field_id(&tbl, "tag").await;
    let rid = tbl
        .insert(&vec_record(emb, &[0.0, 1.0], tag, "t"))
        .await
        .unwrap();
    let token = tbl.table_token();

    let (mut tx, _guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    for n in 0..100 {
        let row = vec_record(emb, &[0.0, 1.0], tag, &n.to_string());
        tbl.update_tx(rid, &row, Some(&mut tx)).await.unwrap();
    }
    assert!(tx.staged_vectors_for(token).is_none_or(|v| v.is_empty()));

    let row = vec_record(emb, &[1.0, 0.0], tag, "t");
    tbl.update_tx(rid, &row, Some(&mut tx)).await.unwrap();
    assert_eq!(tx.staged_vectors_for(token).map(|v| v.len()), Some(1));
}

// Old code: the row was stored and the vector silently left out, or journalled
// with an infinite coordinate.
#[tokio::test]
async fn a_row_with_an_unfit_vector_is_refused() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("vecs"));
    let tbl = repo.get_table("vecs").await.unwrap();
    let op = vector_index_op(&tbl, 2).await;
    tbl.create_index_v2(&op).await.unwrap();
    let emb = field_id(&tbl, "embedding").await;
    let tag = field_id(&tbl, "tag").await;

    let (mut tx, _guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    for bad in [&[][..], &[1.0], &[1.0, 2.0, 3.0]] {
        let row = vec_record(emb, bad, tag, "t");
        let result = tbl.insert_tx(&row, Some(&mut tx)).await;
        assert!(
            matches!(&result, Err(DbError::Validation(m)) if m.contains("vec_idx")),
            "{bad:?}: {result:?}"
        );
    }
}

#[tokio::test]
async fn changed_vector_keeps_value_across_unrelated_update_delete_and_re_add() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("vecs"));
    let tbl = repo.get_table("vecs").await.unwrap();
    let op = vector_index_op(&tbl, 2).await;
    tbl.create_index_v2(&op).await.unwrap();
    let emb = field_id(&tbl, "embedding").await;
    let tag = field_id(&tbl, "tag").await;
    let rid = tbl
        .insert(&vec_record(emb, &[0.0, 1.0], tag, "t"))
        .await
        .unwrap();
    let token = tbl.table_token();
    let staged = &[(rid, vec![1.0f32, 0.0])][..];

    let (mut tx, _guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    tbl.update_tx(rid, &vec_record(emb, &[1.0, 0.0], tag, "t"), Some(&mut tx))
        .await
        .unwrap();
    assert_eq!(tx.staged_vectors_for(token), Some(staged));

    tbl.update_tx(rid, &vec_record(emb, &[1.0, 0.0], tag, "u"), Some(&mut tx))
        .await
        .unwrap();
    assert_eq!(tx.staged_vectors_for(token), Some(staged));
    assert!(tx
        .staged_vector_deletes_for(token)
        .is_none_or(|d| d.is_empty()));

    tbl.delete_tx(rid, Some(&mut tx)).await.unwrap();
    assert_eq!(tx.staged_vectors_for(token), None);
    assert_eq!(tx.staged_vector_deletes_for(token), Some(&[rid][..]));

    let readded = tbl
        .insert_tx(&vec_record(emb, &[1.0, 0.0], tag, "v"), Some(&mut tx))
        .await
        .unwrap();
    assert_ne!(readded, rid);
    assert_eq!(
        tx.staged_vectors_for(token),
        Some(&[(readded, vec![1.0f32, 0.0])][..])
    );
}
