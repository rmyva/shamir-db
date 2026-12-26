//! `min` and `max` walk a sorted index to the extreme key, then read the row
//! the entry names. A write that lands between the two steps — the pause of a
//! concurrent writer — must not reach the answer: the walk falls through to
//! the ordinary scan. The pause is modelled deterministically: the row is
//! rewritten or removed behind the indexes' back, no sleeps.

use std::sync::Arc;

use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_query_types::read::select::Select;
use shamir_query_types::read::{
    AggFunc, AggregateField, OutputSlot, QueryResult, ReadQuery, SelectItem,
};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};
use shamir_tx::{MvccStore, RepoTxGate};
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::support::test_seams::test_support::filter_field_target::id_path;
use crate::TableManager;

struct Fixture {
    table: TableManager,
    mvcc: Arc<MvccStore>,
    gate: Arc<RepoTxGate>,
    data: Arc<dyn Store>,
    info: Arc<dyn Store>,
    history: Arc<dyn Store>,
}

async fn fixture() -> Fixture {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let gate = Arc::new(RepoTxGate::fresh());
    let mvcc = Arc::new(MvccStore::new(Arc::clone(&history), Arc::clone(&gate)));
    let table = TableManager::create("t".into(), Arc::clone(&data), Arc::clone(&info))
        .await
        .unwrap()
        .with_mvcc_store(Arc::clone(&mvcc));
    let interner = table.interner().get().await.unwrap();
    interner.touch_ind("score").unwrap();
    table.interner().persist().await.unwrap();
    Fixture {
        table,
        mvcc,
        gate,
        data,
        info,
        history,
    }
}

async fn score_row(table: &TableManager, score: i64) -> InnerValue {
    let interner = table.interner().get().await.unwrap();
    let mut map = new_map();
    map.insert(
        interner.touch_ind("score").unwrap().into_key(),
        InnerValue::Int(score),
    );
    InnerValue::Map(map)
}

/// Replace a row without telling the sorted index: the entry keeps the old
/// value while the row already holds the new one.
async fn overwrite(fx: &Fixture, id: RecordId, score: i64) {
    let bytes = score_row(&fx.table, score).await.to_bytes().unwrap();
    fx.mvcc
        .set_versioned(RecordKey::from_slice(id.as_bytes()), bytes)
        .await
        .unwrap();
}

/// Remove a row without telling the sorted index: the entry outlives the row.
async fn remove(fx: &Fixture, id: RecordId) {
    fx.mvcc
        .delete_versioned(RecordKey::from_slice(id.as_bytes()))
        .await
        .unwrap();
}

async fn extreme(table: &TableManager, func: AggFunc) -> QueryResult {
    let interner = table.interner().get().await.unwrap();
    let mut query = ReadQuery::new("t");
    query.select = Select {
        items: vec![SelectItem::Aggregate {
            func,
            field: AggregateField::Field(id_path(interner, "score")),
            input: None,
            alias: OutputSlot(0),
            distinct: false,
        }],
        distinct: false,
    };
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    table.read(&query, &ctx).await.unwrap()
}

fn label(result: &QueryResult) -> String {
    result
        .stats
        .as_ref()
        .and_then(|stats| stats.index_used.clone())
        .unwrap_or_default()
}

#[tokio::test]
async fn an_intact_extreme_is_answered_by_the_sorted_index() {
    let fx = fixture().await;
    fx.table
        .create_sorted_index("score_idx", &["score"])
        .await
        .unwrap();
    for score in [1, 2, 3] {
        fx.table
            .insert(&score_row(&fx.table, score).await)
            .await
            .unwrap();
    }
    // The neighbouring path that must not change: an entry the row still
    // backs is answered by the index walk, for both directions.
    let min = extreme(&fx.table, AggFunc::Min).await;
    assert_eq!(min.records.len(), 1);
    assert!(label(&min).contains("_min"), "min label: {}", label(&min));
    let max = extreme(&fx.table, AggFunc::Max).await;
    assert_eq!(max.records.len(), 1);
    assert!(label(&max).contains("_max"), "max label: {}", label(&max));
}

#[tokio::test]
async fn min_skips_a_row_that_left_its_entry_between_the_lookup_and_the_read() {
    let fx = fixture().await;
    fx.table
        .create_sorted_index("score_idx", &["score"])
        .await
        .unwrap();
    let low = fx
        .table
        .insert(&score_row(&fx.table, 1).await)
        .await
        .unwrap();
    for score in [2, 3] {
        fx.table
            .insert(&score_row(&fx.table, score).await)
            .await
            .unwrap();
    }
    // The entry says 1, the row says 5: the walk must fall through and the
    // scan must answer the smallest value the rows still hold.
    overwrite(&fx, low, 5).await;
    let min = extreme(&fx.table, AggFunc::Min).await;
    assert_eq!(min.records.len(), 1);
    assert!(!label(&min).contains("_min"), "min label: {}", label(&min));
    // The entry outlives the row: no "row not found", the scan answers 2.
    remove(&fx, low).await;
    let min = extreme(&fx.table, AggFunc::Min).await;
    assert_eq!(min.records.len(), 1);
    assert!(!label(&min).contains("_min"), "min label: {}", label(&min));
}

#[tokio::test]
async fn max_skips_a_row_that_left_its_entry_between_the_lookup_and_the_read() {
    let fx = fixture().await;
    fx.table
        .create_sorted_index("score_idx", &["score"])
        .await
        .unwrap();
    for score in [1, 2] {
        fx.table
            .insert(&score_row(&fx.table, score).await)
            .await
            .unwrap();
    }
    let high = fx
        .table
        .insert(&score_row(&fx.table, 3).await)
        .await
        .unwrap();
    // The entry says 3, the row says 0: the answer must come from the rows.
    overwrite(&fx, high, 0).await;
    let max = extreme(&fx.table, AggFunc::Max).await;
    assert_eq!(max.records.len(), 1);
    assert!(!label(&max).contains("_max"), "max label: {}", label(&max));
    // The entry outlives the row: the scan answers 2, not an error.
    remove(&fx, high).await;
    let max = extreme(&fx.table, AggFunc::Max).await;
    assert_eq!(max.records.len(), 1);
    assert!(!label(&max).contains("_max"), "max label: {}", label(&max));
}

#[tokio::test]
async fn an_extreme_of_an_empty_table_is_empty() {
    let fx = fixture().await;
    fx.table
        .create_sorted_index("score_idx", &["score"])
        .await
        .unwrap();
    let min = extreme(&fx.table, AggFunc::Min).await;
    assert!(min.records.is_empty());
}
