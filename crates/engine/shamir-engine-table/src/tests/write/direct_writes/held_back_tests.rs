//! #2822 — a pending version of another table holds the committed version back,
//! so the direct writes of this table are done and not visible yet.

use std::sync::Arc;

use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::select::Select;
use shamir_query_types::read::ReadQuery;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_types::types::common::new_map;

use super::support::{score_of, ScoreTable};
use crate::support::test_seams::test_support::filter_field_target::field_target;

async fn scores() -> ScoreTable {
    ScoreTable::new(Arc::new(InMemoryStore::new())).await
}

/// Red while the delete looked for the row at the committed version: the
/// second one found it again and took it off the count twice.
#[tokio::test]
async fn a_second_delete_finds_no_row() {
    let scores = scores().await;
    let table = &scores.table;
    let id = scores.insert(8).await;
    scores.insert(9).await;
    assert_eq!(table.count().await.unwrap(), 2);

    let other_table = scores.gate.assign_next_version_guarded();
    assert!(table.delete_unacknowledged(id).await.unwrap().0);
    assert!(table.get(id).await.is_ok(), "the delete must be held back");
    assert_eq!(
        table.delete_unacknowledged(id).await.unwrap(),
        (false, 0),
        "there is no row to delete"
    );
    other_table.commit();
    assert!(table.get(id).await.is_err());
    assert_eq!(table.count().await.unwrap(), 1);
}

/// Red while the set took the old value at the committed version: the second
/// one removed the entries of the value before the first, whose own stayed.
#[tokio::test]
async fn a_second_set_replaces_the_entries_of_the_first() {
    let scores = scores().await;
    let table = &scores.table;
    table
        .create_unique_index("one_score", &["score"])
        .await
        .unwrap();
    let id = scores.insert(8).await;

    let other_table = scores.gate.assign_next_version_guarded();
    for score in [9, 10] {
        let row = scores.row(score);
        let (created, _) = table.set_unacknowledged(id, &row).await.unwrap();
        assert!(!created);
    }
    assert_eq!(
        table.get(id).await.unwrap(),
        scores.row(8),
        "the sets must be held back"
    );
    other_table.commit();
    assert_eq!(scores.posted(10).await, [id]);
    assert!(scores.posted(9).await.is_empty());
    // Refused as a duplicate while an entry of `id` is left.
    let other = scores.insert(9).await;
    assert_eq!(scores.posted(9).await, [other]);
    let report = table.verify().await.unwrap();
    assert!(report.is_healthy(), "{report:?}");
}

/// A covering read answers from the entry alone, and the entry of a direct
/// write is there before its version is visible.
///
/// Red while the read asked only whether the entry is the newest of its row: it
/// showed the changed row as it will be, and the new one.
#[tokio::test]
async fn a_covering_read_shows_the_committed_rows() {
    let scores = scores().await;
    let table = &scores.table;
    table.drop_sorted_index("by_score", None).await.unwrap();
    table
        .create_sorted_index_with_include("covering", &["score"], vec![vec!["score".to_string()]])
        .await
        .unwrap();
    let changed = scores.insert(20).await;
    scores.insert(40).await;

    let read = || async {
        let interner = table.interner().get().await.unwrap();
        let refs = new_map();
        let context = FilterContext::new(interner, &refs);
        let query = ReadQuery::new("t")
            .select(Select::fields([field_target(interner, "score")]))
            .filter(Filter::Between {
                field: field_target(interner, "score"),
                from: FilterValue::Int(0),
                to: FilterValue::Int(100),
            });
        let result = table.read(&query, &context).await.unwrap();
        let path = result
            .stats
            .as_ref()
            .and_then(|stats| stats.index_used.clone())
            .unwrap_or_default();
        assert!(path.ends_with("_covering"), "{path}");
        let mut found: Vec<i64> = result.records.iter().filter_map(score_of).collect();
        found.sort_unstable();
        found
    };
    assert_eq!(read().await, [20, 40]);

    let other_table = scores.gate.assign_next_version_guarded();
    table
        .set_unacknowledged(changed, &scores.row(25))
        .await
        .unwrap();
    table.insert_unacknowledged(&scores.row(30)).await.unwrap();
    assert_eq!(read().await, [20, 40], "the writes are not visible yet");
    other_table.commit();
    assert_eq!(read().await, [25, 30, 40]);
}
