//! An index can still name a row by a value the row no longer has. Such an
//! entry must not put the row into an answer, nor under a write.

use std::sync::Arc;

use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_repo::repo_types::BoxRepo;
use shamir_engine_table::test_support::schema_test_helpers::query_value_to_inner_tracked;
use shamir_query_builder::write;
use shamir_query_builder::{filter, Query};
use shamir_query_types::filter::Filter;
use shamir_query_types::read::{OpSlot, QueryResult};
use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_tx::IsolationLevel;
use shamir_types::access::Actor;
use shamir_types::types::common::{new_map, TMap};
use shamir_types::types::value::QueryValue;

use crate::repo::RepoInstance;
use crate::table::tests::write::support::dict_scope;
use crate::table::TableConfig;

/// One row with `score` 30 whose `by_score` index also names it by 20.
async fn row_with_a_passed_value(sorted: bool) -> RepoInstance {
    let repo = RepoInstance::new(
        "test".into(),
        BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
        Vec::new(),
    );
    repo.add_table_for_test(TableConfig::new("t"));
    let table = repo.get_table("t").await.unwrap();
    let interner = table.interner().get().await.unwrap();
    let mut rows = Vec::new();
    for score in [30, 20] {
        let mut row = new_map();
        row.insert("score".to_string(), QueryValue::Int(score));
        let (row, new_keys) =
            query_value_to_inner_tracked(&QueryValue::Map(row), interner).unwrap();
        table.interner().save_new_keys(&new_keys).await.unwrap();
        rows.push(row);
    }
    let id = table.insert(&rows[0]).await.unwrap();
    if sorted {
        table
            .create_sorted_index("by_score", &["score"])
            .await
            .unwrap();
        table
            .sorted_indexes()
            .on_record_created(&id, &rows[1], 0)
            .await
            .unwrap();
    } else {
        table.create_index("by_score", &["score"]).await.unwrap();
        table
            .index_manager()
            .on_record_created(&id, &rows[1])
            .await
            .unwrap();
    }
    repo
}

/// A condition only the passed value meets, answered by the index.
async fn passed_value(repo: &RepoInstance, sorted: bool) -> Filter {
    let table = repo.get_table("t").await.unwrap();
    let scope = dict_scope(&table, &["score"]).await;
    if sorted {
        filter::between(scope.as_ref(), "score", 15, 25).unwrap()
    } else {
        filter::eq(scope.as_ref(), "score", 20).unwrap()
    }
}

#[tokio::test]
async fn a_read_does_not_return_the_row_by_a_passed_value() {
    for sorted in [true, false] {
        let repo = row_with_a_passed_value(sorted).await;
        let table = repo.get_table("t").await.unwrap();
        let interner = table.interner().get().await.unwrap();
        let refs: TMap<OpSlot, QueryResult> = new_map();
        let ctx = FilterContext::new(interner, &refs);
        let mut query = Query::from("t").build().unwrap();
        query.r#where = Some(passed_value(&repo, sorted).await);
        let found = table.read(&query, &ctx).await.unwrap().records.len();
        assert_eq!(found, 0, "score is 30, sorted: {sorted}");
    }
}

#[tokio::test]
async fn a_delete_does_not_take_the_row_by_a_passed_value() {
    for sorted in [true, false] {
        let repo = row_with_a_passed_value(sorted).await;
        let table = repo.get_table("t").await.unwrap();
        let interner = table.interner().get().await.unwrap();
        let refs: TMap<OpSlot, QueryResult> = new_map();
        let ctx = FilterContext::new(interner, &refs);
        let delete = write::delete("t")
            .where_(passed_value(&repo, sorted).await)
            .build()
            .unwrap();
        let (mut tx, _guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
        let deleted = table
            .execute_delete_tx(&delete, &ctx, &mut tx, None, &Actor::System, 0)
            .await
            .unwrap();
        assert_eq!(deleted.affected, 0, "sorted: {sorted}");
    }
}
