//! A row read through an index is checked against what the query asked: its
//! entry may be behind the row. The tests write rows past the indexes.

use std::sync::Arc;

use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_query_types::admin::types::CreateIndexOp;
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::select::Select;
use shamir_query_types::read::{
    AggFunc, AggregateField, FieldId, IdPath, OutputSlot, QueryResult, ReadQuery, SelectItem,
};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};
use shamir_tx::{IsolationLevel, MvccStore, RepoTxGate, TxContext, TxId};
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::support::test_seams::test_support::filter_field_target::{field_target, id_path};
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
    interner.touch_ind("name").unwrap();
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

async fn row(table: &TableManager, score: i64, name: &str) -> InnerValue {
    let interner = table.interner().get().await.unwrap();
    let mut map = new_map();
    map.insert(
        interner.touch_ind("score").unwrap().into_key(),
        InnerValue::Int(score),
    );
    map.insert(
        interner.touch_ind("name").unwrap().into_key(),
        InnerValue::Str(name.to_owned()),
    );
    InnerValue::Map(map)
}

/// Replace a row without telling the indexes.
async fn overwrite(fx: &Fixture, id: RecordId, score: i64, name: &str) {
    let bytes = row(&fx.table, score, name).await.to_bytes().unwrap();
    fx.mvcc
        .set_versioned(RecordKey::from_slice(id.as_bytes()), bytes)
        .await
        .unwrap();
}

async fn read(table: &TableManager, query: &ReadQuery, tx: Option<&TxContext>) -> QueryResult {
    let interner = table.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    table.read_tx(query, &ctx, tx).await.unwrap()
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
    read(table, &query, None).await
}

#[tokio::test]
async fn min_skips_an_entry_the_row_no_longer_backs() {
    let fx = fixture().await;
    fx.table
        .create_sorted_index("score_idx", &["score"])
        .await
        .unwrap();
    let low = fx
        .table
        .insert(&row(&fx.table, 1, "a").await)
        .await
        .unwrap();
    for score in [2, 3] {
        fx.table
            .insert(&row(&fx.table, score, "b").await)
            .await
            .unwrap();
    }
    // The entry says 1, the row says 5: a scan answers 2 and 5.
    overwrite(&fx, low, 5, "a").await;
    let min = extreme(&fx.table, AggFunc::Min).await;
    assert!(!min
        .stats
        .unwrap()
        .index_used
        .unwrap_or_default()
        .contains("_min"));
    // The entry outlives the row.
    fx.mvcc
        .delete_versioned(RecordKey::from_slice(low.as_bytes()))
        .await
        .unwrap();
    let min = extreme(&fx.table, AggFunc::Min).await;
    assert_eq!(min.records.len(), 1);
    assert!(!min
        .stats
        .unwrap()
        .index_used
        .unwrap_or_default()
        .contains("_min"));
}

#[tokio::test]
async fn a_covering_entry_of_an_unknown_version_is_compared_with_the_row() {
    let fx = fixture().await;
    fx.table
        .create_sorted_index_with_include("score_idx", &["score"], vec![vec!["name".to_string()]])
        .await
        .unwrap();
    let id = fx
        .table
        .insert(&row(&fx.table, 30, "old").await)
        .await
        .unwrap();
    overwrite(&fx, id, 90, "new").await;
    // As after a restart: the same stores, no versions in memory.
    let mvcc = Arc::new(MvccStore::new(
        Arc::clone(&fx.history),
        Arc::clone(&fx.gate),
    ));
    let reopened = TableManager::create("t".into(), Arc::clone(&fx.data), Arc::clone(&fx.info))
        .await
        .unwrap()
        .with_mvcc_store(mvcc);
    let interner = reopened.interner().get().await.unwrap();
    let query = ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "name")]))
        .filter(Filter::Between {
            field: field_target(interner, "score"),
            from: FilterValue::Int(20),
            to: FilterValue::Int(40),
        });
    let result = read(&reopened, &query, None).await;
    assert!(result.records.is_empty(), "{:?}", result.records);
}

async fn with_lower_index(fx: &Fixture) -> ReadQuery {
    let interner = fx.table.interner().get().await.unwrap();
    let name = interner.touch_ind("name").unwrap().into_key().id();
    let op = CreateIndexOp {
        create_index: "name_lower".into(),
        table: "t".into(),
        fields: vec![IdPath::new(vec![FieldId::new(name).unwrap()]).unwrap()],
        unique: false,
        sorted: false,
        repo: "main".into(),
        index_type: Some("functional".into()),
        fts_tokenizer: None,
        fts_language: None,
        functional_op: Some("lower".into()),
        functional_args: None,
        vector_dim: None,
        vector_metric: None,
        vector_quantization: None,
        include: Vec::new(),
        if_not_exists: false,
    };
    fx.table.create_index_v2(&op).await.unwrap();
    ReadQuery::new("t").filter(Filter::Computed {
        expr_op: "lower".into(),
        field: field_target(interner, "name"),
        expr_args: None,
        cmp: "eq".into(),
        value: FilterValue::String("alice".into()),
    })
}

#[tokio::test]
async fn a_functional_lookup_checks_the_row_it_read() {
    let fx = fixture().await;
    let query = with_lower_index(&fx).await;
    let id = fx
        .table
        .insert(&row(&fx.table, 1, "Alice").await)
        .await
        .unwrap();
    assert_eq!(read(&fx.table, &query, None).await.records.len(), 1);
    overwrite(&fx, id, 1, "Bob").await;
    let result = read(&fx.table, &query, None).await;
    assert!(result.records.is_empty(), "{:?}", result.records);
}

#[tokio::test]
async fn a_pessimistic_functional_search_sees_its_own_insert() {
    let fx = fixture().await;
    let query = with_lower_index(&fx).await;
    let mut tx = TxContext::new(TxId::new(1), 0, u64::MAX, IsolationLevel::Pessimistic);
    let value = row(&fx.table, 1, "Alice").await;
    fx.table.insert_tx(&value, Some(&mut tx)).await.unwrap();
    let result = read(&fx.table, &query, Some(&tx)).await;
    assert_eq!(result.records.len(), 1);
}
