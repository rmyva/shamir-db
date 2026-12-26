//! Sorted, full-text and functional entries of lost commits are taken back.

use serial_test::serial;

use super::harness::*;

#[tokio::test]
#[serial]
async fn lost_commits_leave_every_index_kind_as_it_was() {
    let Fixture { dir, repo } = fixture().await;
    let table = repo.get_table("t").await.unwrap();
    table
        .create_sorted_index("by_status", &["status"])
        .await
        .unwrap();
    index2(&table, "fts", "body").await;
    index2(&table, "functional", "name").await;
    let kept = [("status", "a"), ("body", "one two"), ("name", "Ann")];
    let other = [("status", "b"), ("body", "three"), ("name", "Bob")];
    let changed = [("status", "c"), ("body", "two four"), ("name", "Cid")];
    let kept = row(&table, &kept).await;
    let other = row(&table, &other).await;
    let changed = row(&table, &changed).await;
    let first = insert(&repo, "t", &kept).await;
    let second = insert(&repo, "t", &other).await;

    let stalled = stall(&repo, dir.path()).await;
    let before = postings(&table).await;
    update(&repo, first, &changed).await;
    delete(&repo, second).await;
    insert(&repo, "t", &changed).await;
    assert_ne!(postings(&table).await, before);
    drop(table);
    let repo = power_cut(repo, dir.path(), stalled).await;

    let table = repo.get_table("t").await.unwrap();
    assert_eq!(postings(&table).await, before);
}
