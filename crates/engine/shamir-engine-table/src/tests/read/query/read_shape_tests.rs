//! A read answers every clause of its query or refuses it.

use std::sync::Arc;

use crate::support::test_seams::test_support::filter_field_target::field_target;
use crate::TableManager;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::select::Select;
use shamir_query_types::read::{
    At, FieldId, FieldTarget, GroupBy, IdPath, OrderBy, OrderDirection, OutputSlot, Pagination,
    QueryResult, ReadQuery, SelectItem, Temporal,
};
use shamir_query_types::write::DVal;
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};
use shamir_tx::{IsolationLevel, MvccStore, RepoTxGate, Retention, TxContext, TxId};
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};

struct Fixture {
    tbl: TableManager,
    mvcc: Arc<MvccStore>,
    gate: Arc<RepoTxGate>,
    ids: Vec<RecordId>,
}

/// Rows `{n, addr: {city}}` for n = 1, 2, 3 in cities b, a, c, with a field
/// `m` that is null on the first row and absent on the others.
async fn fixture() -> Fixture {
    let store = || -> Arc<dyn Store> { Arc::new(InMemoryStore::new()) };
    let base = TableManager::create("t".into(), store(), store())
        .await
        .unwrap();
    let gate = Arc::new(RepoTxGate::fresh());
    let mvcc = Arc::new(MvccStore::new(store(), Arc::clone(&gate)));
    mvcc.set_retention(Retention::keep_history()).unwrap();
    let tbl = base
        .with_mvcc_store(Arc::clone(&mvcc))
        .with_changefeed(Arc::clone(&gate));

    let interner = tbl.interner().get().await.unwrap();
    let key = |name: &str| interner.touch_ind(name).unwrap().into_key();
    let (n, m, addr, city) = (key("n"), key("m"), key("addr"), key("city"));
    // Spelled by a query that orders by the default label of COUNT(*).
    key("count");
    tbl.interner().persist().await.unwrap();

    let mut ids = Vec::new();
    for (at, name) in ["b", "a", "c"].into_iter().enumerate() {
        let mut nested = new_map();
        nested.insert(city.clone(), InnerValue::Str(name.into()));
        let mut row = new_map();
        row.insert(n.clone(), InnerValue::Int(at as i64 + 1));
        row.insert(addr.clone(), InnerValue::Map(nested));
        if at == 0 {
            row.insert(m.clone(), InnerValue::Null);
        }
        ids.push(tbl.insert(&InnerValue::Map(row)).await.unwrap());
    }
    Fixture {
        tbl,
        mvcc,
        gate,
        ids,
    }
}

async fn path(f: &Fixture, names: &[&str]) -> IdPath {
    let interner = f.tbl.interner().get().await.unwrap();
    IdPath::new(
        names
            .iter()
            .map(|name| FieldId::new(interner.get_ind(name).unwrap().id()).unwrap())
            .collect(),
    )
    .unwrap()
}

async fn target(f: &Fixture, name: &str) -> FieldTarget {
    field_target(f.tbl.interner().get().await.unwrap(), name)
}

async fn run(f: &Fixture, query: &ReadQuery) -> Result<QueryResult, DbError> {
    let refs = new_map();
    let ctx = FilterContext::new(f.tbl.interner().get().await.unwrap(), &refs);
    f.tbl.read(query, &ctx).await
}

async fn assert_refused(f: &Fixture, query: &ReadQuery, needle: &str) {
    match run(f, query).await {
        Err(DbError::Validation(message)) => assert!(message.contains(needle), "{message}"),
        other => panic!("expected a refusal naming {needle:?}, got {other:?}"),
    }
}

async fn select_n(f: &Fixture) -> ReadQuery {
    ReadQuery::new("t").select(Select::fields([target(f, "n").await]))
}

fn count_all(slot: u64) -> SelectItem {
    SelectItem::CountAll {
        alias: OutputSlot(slot),
    }
}

fn history() -> Temporal {
    Temporal::History {
        from: None,
        to: None,
        limit: None,
        order: OrderDirection::Asc,
    }
}

fn as_of(f: &Fixture) -> Temporal {
    Temporal::AsOf {
        at: At::Version(f.gate.last_committed()),
    }
}

/// `SELECT addr.city, count(*) GROUP BY addr.city`.
async fn by_city(f: &Fixture) -> ReadQuery {
    let city = path(f, &["addr", "city"]).await;
    let mut query = ReadQuery::new("t");
    query.select = Select {
        items: vec![
            SelectItem::Field {
                path: FieldTarget::Source(city.clone()),
                alias: OutputSlot(0),
            },
            count_all(1),
        ],
        distinct: false,
    };
    query.group_by = Some(GroupBy {
        fields: vec![city],
        having: None,
        output_slots: vec![OutputSlot(0)],
    });
    query
}

fn column(result: &QueryResult, name: &str) -> Vec<QueryValue> {
    result
        .records
        .iter()
        .map(|row| row.get_value_owned(name).unwrap())
        .collect()
}

fn strings(values: &[&str]) -> Vec<QueryValue> {
    values
        .iter()
        .map(|v| QueryValue::Str((*v).into()))
        .collect()
}

#[tokio::test]
async fn history_refuses_the_clauses_it_does_not_apply() {
    let f = fixture().await;
    let base = select_n(&f).await;
    let n = target(&f, "n").await;

    let mut ordered = base.clone().order_by(OrderBy::desc(n.clone()));
    ordered.temporal = history();
    assert_refused(&f, &ordered, "ORDER BY").await;

    let mut distinct = base.clone();
    distinct.select.distinct = true;
    distinct.temporal = history();
    assert_refused(&f, &distinct, "DISTINCT").await;

    let mut grouped = by_city(&f).await;
    grouped.temporal = history();
    assert_refused(&f, &grouped, "GROUP BY").await;

    let mut counted = ReadQuery::new("t");
    counted.select.items = vec![count_all(0)];
    counted.temporal = history();
    assert_refused(&f, &counted, "aggregates").await;

    let mut explained = base.clone();
    explained.explain = true;
    explained.temporal = history();
    assert_refused(&f, &explained, "explain").await;

    let mut keyset = base
        .order_by(OrderBy::asc(n))
        .pagination(Pagination::after(vec![DVal::Int(1)], Some(1)));
    keyset.temporal = history();
    assert_refused(&f, &keyset, "Pagination::After").await;
}

#[tokio::test]
async fn history_pages_the_timeline() {
    let f = fixture().await;
    let bytes = InnerValue::Map(new_map()).to_bytes().unwrap();
    f.mvcc
        .set_versioned(RecordKey::from_slice(f.ids[0].as_bytes()), bytes)
        .await
        .unwrap();

    let mut query = select_n(&f)
        .await
        .pagination(Pagination::LimitOffset {
            limit: Some(2),
            offset: 1,
        })
        .count_total(true);
    query.temporal = history();
    let result = run(&f, &query).await.unwrap();
    assert_eq!(result.records.len(), 2);
    assert_eq!(result.pagination.unwrap().total_count, Some(4));
}

#[tokio::test]
async fn as_of_refuses_with_version_and_explain() {
    let f = fixture().await;
    let mut versioned = select_n(&f).await;
    versioned.with_version = true;
    versioned.temporal = as_of(&f);
    assert_refused(&f, &versioned, "with_version").await;

    let mut explained = select_n(&f).await;
    explained.explain = true;
    explained.temporal = as_of(&f);
    assert_refused(&f, &explained, "explain").await;
}

#[tokio::test]
async fn as_of_keyset_refuses_collapsing_reads() {
    let f = fixture().await;
    let n = target(&f, "n").await;
    let after = Pagination::after(vec![DVal::Int(1)], Some(1));

    let mut distinct = select_n(&f)
        .await
        .order_by(OrderBy::asc(n.clone()))
        .pagination(after.clone());
    distinct.select.distinct = true;
    distinct.temporal = as_of(&f);
    assert_refused(&f, &distinct, "Pagination::After").await;

    let mut grouped = by_city(&f)
        .await
        .order_by(OrderBy::asc(FieldTarget::Output(OutputSlot(0))))
        .pagination(after.clone());
    grouped.temporal = as_of(&f);
    assert_refused(&f, &grouped, "Pagination::After").await;

    let mut short_key = select_n(&f)
        .await
        .order_by(OrderBy::asc(n.clone()))
        .pagination(Pagination::after(vec![DVal::Int(1), DVal::Int(1)], Some(1)));
    short_key.temporal = as_of(&f);
    assert_refused(&f, &short_key, "Pagination::After").await;

    let mut unindexable = select_n(&f)
        .await
        .order_by(OrderBy::asc(n))
        .pagination(Pagination::after(vec![DVal::Array(vec![])], Some(1)));
    unindexable.temporal = as_of(&f);
    assert_refused(&f, &unindexable, "indexable scalar").await;
}

#[tokio::test]
async fn as_of_keyset_counts_the_total() {
    let f = fixture().await;
    let mut query = select_n(&f)
        .await
        .order_by(OrderBy::asc(target(&f, "n").await))
        .pagination(Pagination::after(vec![DVal::Int(1)], Some(1)))
        .count_total(true);
    query.temporal = as_of(&f);
    let result = run(&f, &query).await.unwrap();
    assert_eq!(column(&result, "n"), [QueryValue::Int(2)]);
    let info = result.pagination.unwrap();
    assert_eq!(info.total_count, Some(3));
    assert!(info.has_next);
}

#[tokio::test]
async fn groups_order_by_a_nested_grouping_field_and_by_a_label() {
    let f = fixture().await;
    let city = FieldTarget::Source(path(&f, &["addr", "city"]).await);
    for temporal in [Temporal::Latest, as_of(&f)] {
        let mut query = by_city(&f).await.order_by(OrderBy::desc(city.clone()));
        query.temporal = temporal;
        let result = run(&f, &query).await.unwrap();
        assert_eq!(column(&result, "city"), strings(&["c", "b", "a"]));
    }

    let mut by_label = by_city(&f).await;
    by_label.order_by = Some(OrderBy::desc(target(&f, "count").await));
    assert_eq!(run(&f, &by_label).await.unwrap().records.len(), 3);
}

#[tokio::test]
async fn groups_refuse_an_order_their_rows_do_not_hold() {
    let f = fixture().await;
    let unrelated = by_city(&f)
        .await
        .order_by(OrderBy::asc(target(&f, "n").await));
    assert_refused(&f, &unrelated, "grouped query").await;

    let by_id = by_city(&f)
        .await
        .order_by(OrderBy::asc(FieldTarget::RecordIdentity));
    assert_refused(&f, &by_id, "_id").await;

    let no_slot = select_n(&f)
        .await
        .order_by(OrderBy::asc(FieldTarget::Output(OutputSlot(9))));
    assert_refused(&f, &no_slot, "output slot 9").await;
}

/// A null and an absent grouping value are two groups with one output row.
#[tokio::test]
async fn distinct_applies_to_groups_read_over_a_sorted_index() {
    let f = fixture().await;
    f.tbl.create_sorted_index("n_idx", &["n"]).await.unwrap();
    // Rows 1 and 2: `m` null on one, absent on the other.
    let mut query = ReadQuery::new("t").filter(Filter::Between {
        field: target(&f, "n").await,
        from: FilterValue::Int(1),
        to: FilterValue::Int(2),
    });
    query.select = Select {
        items: vec![count_all(0)],
        distinct: false,
    };
    query.group_by = Some(GroupBy {
        fields: vec![path(&f, &["m"]).await],
        having: None,
        output_slots: vec![],
    });
    assert_eq!(run(&f, &query).await.unwrap().records.len(), 2);
    query.select.distinct = true;
    let result = run(&f, &query).await.unwrap();
    assert!(result
        .stats
        .as_ref()
        .and_then(|stats| stats.index_used.as_deref())
        .is_some_and(|label| label.starts_with("sorted_idx_")));
    assert_eq!(result.records.len(), 1);
}

#[tokio::test]
async fn an_index_does_not_drop_row_versions() {
    let f = fixture().await;
    f.tbl.create_sorted_index("n_idx", &["n"]).await.unwrap();
    f.tbl.create_index("n_hash", &["n"]).await.unwrap();
    let n = target(&f, "n").await;
    let range = Filter::Gte {
        field: n.clone(),
        value: FilterValue::Int(1),
    };
    let queries = [
        select_n(&f)
            .await
            .filter(range.clone())
            .order_by(OrderBy::asc(n.clone())),
        select_n(&f)
            .await
            .filter(range)
            .pagination(Pagination::LimitOffset {
                limit: Some(2),
                offset: 0,
            }),
        select_n(&f)
            .await
            .filter(Filter::Eq {
                field: n.clone(),
                value: FilterValue::Int(2),
            })
            .pagination(Pagination::LimitOffset {
                limit: Some(1),
                offset: 0,
            }),
        select_n(&f)
            .await
            .order_by(OrderBy::asc(n))
            .pagination(Pagination::after(vec![DVal::Int(1)], Some(2))),
    ];
    for mut query in queries {
        query.with_version = true;
        let result = run(&f, &query).await.unwrap();
        let versions = result.versions.expect("versions");
        assert!(!versions.is_empty());
        assert_eq!(versions.len(), result.records.len());
    }
}

#[tokio::test]
async fn a_snapshot_keyset_refuses_an_output_order() {
    let f = fixture().await;
    let mut order = OrderBy::asc(FieldTarget::RecordIdentity);
    order
        .items
        .extend(OrderBy::asc(FieldTarget::Output(OutputSlot(0))).items);
    let mut query = select_n(&f).await.order_by(order);
    query.select.items = vec![SelectItem::Field {
        path: target(&f, "n").await,
        alias: OutputSlot(0),
    }];

    let refs = new_map();
    let ctx = FilterContext::new(f.tbl.interner().get().await.unwrap(), &refs);
    let version = f.gate.last_committed();
    let tx = TxContext::new(TxId::new(1), 0, version, IsolationLevel::Snapshot);
    match f.tbl.read_tx(&query, &ctx, Some(&tx)).await {
        Err(DbError::Validation(message)) => {
            assert!(message.contains("selected output"), "{message}")
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}
