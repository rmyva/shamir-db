use shamir_storage::error::DbError;
use shamir_tx::IsolationLevel;
use shamir_types::core::interner::InternerKey;
use shamir_types::types::common::new_map_wc;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::table::tests::read::vector::filtered_ann::shared::filtered_ann_tests::*;
use crate::table::TableConfig;

fn nested_record(emb_key: u64, tag_key: u64) -> InnerValue {
    let mut m = new_map_wc(2);
    m.insert(
        InternerKey::new(emb_key),
        InnerValue::List(vec![
            InnerValue::List(vec![InnerValue::F64(1.0)]),
            InnerValue::F64(2.0),
            InnerValue::F64(3.0),
        ]),
    );
    m.insert(InternerKey::new(tag_key), InnerValue::Str("n".into()));
    InnerValue::Map(m)
}

#[tokio::test]
async fn direct_insert_refuses_wrong_length_and_nested_but_admits_the_dim_valid_sibling() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("vecs"));
    let tbl = repo.get_table("vecs").await.unwrap();
    let op = vector_index_op(&tbl, 2).await;
    tbl.create_index_v2(&op).await.unwrap();
    let emb = field_id(&tbl, "embedding").await;
    let tag = field_id(&tbl, "tag").await;

    for bad in [
        vec_record(emb, &[1.0], tag, "t"),
        vec_record(emb, &[1.0, 2.0, 3.0], tag, "t"),
        nested_record(emb, tag),
    ] {
        let result = tbl.insert(&bad).await;
        assert!(
            matches!(&result, Err(DbError::Validation(m)) if m.contains("vec_idx")),
            "{result:?}"
        );
        assert_eq!(tbl.count().await.unwrap(), 0);
        assert!(tbl.is_proven_empty().await.unwrap());
    }

    let rid = tbl
        .insert(&vec_record(emb, &[1.0, 0.0], tag, "ok"))
        .await
        .unwrap();
    assert_eq!(tbl.count().await.unwrap(), 1);
    assert!(tbl.get(rid).await.is_ok());
}

#[tokio::test]
async fn insert_many_with_a_bad_row_stores_nothing() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("vecs"));
    let tbl = repo.get_table("vecs").await.unwrap();
    let op = vector_index_op(&tbl, 2).await;
    tbl.create_index_v2(&op).await.unwrap();
    let emb = field_id(&tbl, "embedding").await;
    let tag = field_id(&tbl, "tag").await;

    let values = vec![
        vec_record(emb, &[1.0, 0.0], tag, "ok"),
        vec_record(emb, &[1.0, 2.0, 3.0], tag, "bad"),
    ];
    let result = tbl.insert_many(&values).await;
    assert!(
        matches!(&result, Err(DbError::Validation(m)) if m.contains("vec_idx")),
        "{result:?}"
    );
    assert_eq!(tbl.count().await.unwrap(), 0);
    assert!(tbl.is_proven_empty().await.unwrap());

    let ok = tbl.insert_many(&values[..1]).await.unwrap();
    assert_eq!(ok.len(), 1);
    assert_eq!(tbl.count().await.unwrap(), 1);
}

#[tokio::test]
async fn set_refuses_bad_vectors_on_missing_and_existing_rows_and_keeps_them_unchanged() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("vecs"));
    let tbl = repo.get_table("vecs").await.unwrap();
    let op = vector_index_op(&tbl, 2).await;
    tbl.create_index_v2(&op).await.unwrap();
    let emb = field_id(&tbl, "embedding").await;
    let tag = field_id(&tbl, "tag").await;
    let good = vec_record(emb, &[1.0, 0.0], tag, "ok");
    let rid = tbl.insert(&good).await.unwrap();

    let missing = RecordId([9u8; 16]);
    for bad in [vec_record(emb, &[1.0], tag, "b"), nested_record(emb, tag)] {
        let result = tbl.set(missing, &bad).await;
        assert!(
            matches!(&result, Err(DbError::Validation(m)) if m.contains("vec_idx")),
            "{result:?}"
        );
        assert_eq!(tbl.count().await.unwrap(), 1);
    }
    assert!(matches!(tbl.get(missing).await, Err(DbError::NotFound(_))));
    let created_rid = RecordId([7u8; 16]);
    assert!(matches!(tbl.set(created_rid, &good).await, Ok(true)));
    assert_eq!(tbl.count().await.unwrap(), 2);

    for bad in [vec_record(emb, &[1.0], tag, "b"), nested_record(emb, tag)] {
        let result = tbl.set(rid, &bad).await;
        assert!(
            matches!(&result, Err(DbError::Validation(m)) if m.contains("vec_idx")),
            "{result:?}"
        );
        assert_eq!(tbl.get(rid).await.unwrap(), good);
        assert_eq!(tbl.count().await.unwrap(), 2);
    }
    let other = vec_record(emb, &[0.0, 1.0], tag, "ok");
    assert!(matches!(tbl.set(rid, &other).await, Ok(false)));
    assert_eq!(tbl.get(rid).await.unwrap(), other);
}

#[tokio::test]
async fn tx_insert_and_update_refuse_bad_vectors_without_staging() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("vecs"));
    let tbl = repo.get_table("vecs").await.unwrap();
    let op = vector_index_op(&tbl, 2).await;
    tbl.create_index_v2(&op).await.unwrap();
    let emb = field_id(&tbl, "embedding").await;
    let tag = field_id(&tbl, "tag").await;
    let token = tbl.table_token();
    let rid = tbl
        .insert(&vec_record(emb, &[1.0, 0.0], tag, "ok"))
        .await
        .unwrap();

    let (mut tx, _guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    for bad in [vec_record(emb, &[1.0], tag, "b"), nested_record(emb, tag)] {
        let inserted = tbl.insert_tx(&bad, Some(&mut tx)).await;
        assert!(
            matches!(&inserted, Err(DbError::Validation(m)) if m.contains("vec_idx")),
            "{inserted:?}"
        );
        let updated = tbl.update_tx(rid, &bad, Some(&mut tx)).await;
        assert!(
            matches!(&updated, Err(DbError::Validation(m)) if m.contains("vec_idx")),
            "{updated:?}"
        );
        assert!(tx.staged_vectors_for(token).is_none_or(|v| v.is_empty()));
        assert!(tx
            .staged_vector_deletes_for(token)
            .is_none_or(|d| d.is_empty()));
    }
    assert_eq!(tbl.count().await.unwrap(), 1);
    assert_eq!(
        tbl.get(rid).await.unwrap(),
        vec_record(emb, &[1.0, 0.0], tag, "ok")
    );

    let staged = tbl
        .insert_tx(&vec_record(emb, &[0.0, 1.0], tag, "v"), Some(&mut tx))
        .await
        .unwrap();
    assert_eq!(
        tx.staged_vectors_for(token),
        Some(&[(staged, vec![0.0f32, 1.0])][..])
    );
    tbl.update_tx(rid, &vec_record(emb, &[0.5, 0.5], tag, "u"), Some(&mut tx))
        .await
        .unwrap();
    assert!(tx
        .staged_vectors_for(token)
        .is_some_and(|v| v.contains(&(rid, vec![0.5f32, 0.5]))));
}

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
        .insert(&{
            let mut rec = vec_record(emb, &[0.0, 1.0], tag, "t");
            if let InnerValue::Map(m) = &mut rec {
                m.insert(
                    InternerKey::new(emb),
                    InnerValue::List(vec![InnerValue::Int(0), InnerValue::Int(1)]),
                );
            }
            rec
        })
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
