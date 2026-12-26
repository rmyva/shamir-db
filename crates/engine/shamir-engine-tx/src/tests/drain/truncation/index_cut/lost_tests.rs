//! What a lost commit left in the indexes and the journal is taken back.

use std::sync::Arc;

use serial_test::serial;
use shamir_storage::error::DbError;
use shamir_tx::changefeed::cold::events_in_range;
use shamir_tx::{CommitVisibility, IsolationLevel};
use shamir_types::core::interner::InternerKey;
use shamir_types::types::common::new_map_wc;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use super::harness::*;
use crate::index2::backend::{IndexQuery, IndexResult};
use crate::repo::RepoInstance;

#[tokio::test]
#[serial]
async fn lost_unique_insert_can_be_made_again() {
    let Fixture { dir, repo } = unique_fixture().await;
    let table = repo.get_table("t").await.unwrap();
    let value = row(&table, &[("email", "b@x")]).await;
    drop(table);

    let stalled = stall(&repo, dir.path()).await;
    let lost = insert(&repo, "t", &value).await;
    let repo = power_cut(repo, dir.path(), stalled).await;

    let table = repo.get_table("t").await.unwrap();
    assert!(table.get(lost).await.is_err(), "the commit is lost");
    assert_eq!(owner(&table, "b@x").await, None);
    let again = row(&table, &[("email", "b@x")]).await;
    try_insert(&repo, "t", &again).await.expect("value is free");
}

#[tokio::test]
#[serial]
async fn lost_delete_keeps_the_value_taken() {
    let Fixture { dir, repo } = unique_fixture().await;
    let table = repo.get_table("t").await.unwrap();
    let value = row(&table, &[("email", "a@x")]).await;
    drop(table);
    let rid = insert(&repo, "t", &value).await;

    let stalled = stall(&repo, dir.path()).await;
    delete(&repo, rid).await;
    let repo = power_cut(repo, dir.path(), stalled).await;

    let table = repo.get_table("t").await.unwrap();
    assert!(table.get(rid).await.is_ok(), "the delete is lost");
    assert_eq!(owner(&table, "a@x").await, Some(rid));
    let again = row(&table, &[("email", "a@x")]).await;
    let refused = try_insert(&repo, "t", &again).await;
    assert!(
        matches!(refused, Err(DbError::DuplicateKey(_))),
        "{refused:?}"
    );
}

/// Two lost commits on one key are taken back newest first.
#[tokio::test]
#[serial]
async fn lost_delete_and_lost_insert_of_one_value_give_it_back() {
    let Fixture { dir, repo } = unique_fixture().await;
    let table = repo.get_table("t").await.unwrap();
    let value = row(&table, &[("email", "a@x")]).await;
    drop(table);
    let first = insert(&repo, "t", &value).await;

    let stalled = stall(&repo, dir.path()).await;
    delete(&repo, first).await;
    insert(&repo, "t", &value).await;
    let repo = power_cut(repo, dir.path(), stalled).await;

    let table = repo.get_table("t").await.unwrap();
    assert_eq!(owner(&table, "a@x").await, Some(first));
}

#[tokio::test]
#[serial]
async fn two_cuts_in_a_row() {
    let Fixture { dir, mut repo } = unique_fixture().await;
    for value in ["a@x", "b@x"] {
        let table = repo.get_table("t").await.unwrap();
        let record = row(&table, &[("email", value)]).await;
        drop(table);
        let stalled = stall(&repo, dir.path()).await;
        insert(&repo, "t", &record).await;
        repo = power_cut(repo, dir.path(), stalled).await;
        let table = repo.get_table("t").await.unwrap();
        assert_eq!(owner(&table, value).await, None, "{value}");
    }
}

#[tokio::test]
#[serial]
async fn lost_event_is_not_kept_in_the_journal() {
    let Fixture { dir, repo } = fixture().await;
    insert(&repo, "t", &InnerValue::Str("a".into())).await;

    let stalled = stall(&repo, dir.path()).await;
    let kept = stalled.kept;
    insert(&repo, "t", &InnerValue::Str("b".into())).await;
    let store = repo.core.follower_journal_store().await.unwrap();
    // The journal writer is a task of its own.
    while events_in_range(store.as_ref(), kept, u64::MAX, 16)
        .await
        .unwrap()
        .is_empty()
    {
        tokio::task::yield_now().await;
    }
    drop(store);
    let repo = power_cut(repo, dir.path(), stalled).await;

    let visible = repo.tx_gate().await.unwrap().last_committed();
    let store = repo.core.follower_journal_store().await.unwrap();
    let above = events_in_range(store.as_ref(), visible, u64::MAX, 16)
        .await
        .unwrap();
    assert!(above.is_empty(), "served above {visible}: {above:?}");
}

async fn vector_row(repo: &RepoInstance) -> InnerValue {
    let table = repo.get_table("t").await.unwrap();
    let field = index_name(&table, "embedding").await;
    let mut map = new_map_wc(1);
    let vector = [1.0, 0.0, 0.0].map(InnerValue::F64).to_vec();
    map.insert(InternerKey::new(field), InnerValue::List(vector));
    InnerValue::Map(map)
}

async fn finds_vector(repo: &RepoInstance, rid: RecordId) -> bool {
    let table = repo.get_table("t").await.unwrap();
    let backends = table.index2_registry().all_backends().await;
    let backend = backends
        .iter()
        .find(|backend| backend.descriptor().name == "vector_idx")
        .map(Arc::clone)
        .expect("vector backend");
    let found = backend
        .lookup(IndexQuery::Vector {
            vec: vec![1.0, 0.0, 0.0],
            k: 10,
            opts: crate::index2::vector::SearchOpts::default(),
        })
        .await
        .unwrap();
    let IndexResult::Ranked(hits) = found else {
        panic!("vector lookup returns ranked hits");
    };
    hits.iter().any(|(hit, _)| *hit == rid)
}

#[tokio::test]
#[serial]
async fn lost_delete_keeps_the_vector() {
    let Fixture { dir, repo } = fixture().await;
    let table = repo.get_table("t").await.unwrap();
    index2(&table, "vector", "embedding").await;
    drop(table);
    let value = vector_row(&repo).await;
    let rid = insert(&repo, "t", &value).await;

    let stalled = stall(&repo, dir.path()).await;
    delete(&repo, rid).await;
    let repo = power_cut(repo, dir.path(), stalled).await;

    assert!(finds_vector(&repo, rid).await, "vector gone");
}

#[tokio::test]
#[serial]
async fn lost_vector_insert_is_not_found() {
    let Fixture { dir, repo } = fixture().await;
    let table = repo.get_table("t").await.unwrap();
    index2(&table, "vector", "embedding").await;
    drop(table);
    let value = vector_row(&repo).await;

    let stalled = stall(&repo, dir.path()).await;
    let rid = insert(&repo, "t", &value).await;
    let repo = power_cut(repo, dir.path(), stalled).await;

    assert!(!finds_vector(&repo, rid).await, "lost vector found");
}

/// The vector rows of an AsyncIndex commit are on record before its postings.
#[tokio::test]
#[serial]
async fn lost_async_commit_with_a_vector_frees_its_unique_value() {
    let Fixture { dir, repo } = unique_fixture().await;
    let table = repo.get_table("t").await.unwrap();
    index2(&table, "vector", "embedding").await;
    let email = index_name(&table, "email").await;
    drop(table);
    let InnerValue::Map(mut map) = vector_row(&repo).await else {
        unreachable!("vector rows are maps");
    };
    map.insert(InternerKey::new(email), InnerValue::Str("v@x".into()));
    let value = InnerValue::Map(map);

    let stalled = stall(&repo, dir.path()).await;
    let table = repo.get_table("t").await.unwrap();
    let (mut tx, guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    tx.set_visibility(CommitVisibility::AsyncIndex);
    table.insert_tx(&value, Some(&mut tx)).await.unwrap();
    let mut outcome = repo.commit_tx(tx).await.unwrap();
    let tail = outcome.take_background().expect("AsyncIndex tail");
    tail.join().await;
    drop((guard, table));
    let repo = power_cut(repo, dir.path(), stalled).await;

    let table = repo.get_table("t").await.unwrap();
    assert_eq!(owner(&table, "v@x").await, None);
}
