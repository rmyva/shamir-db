//! An answer does not depend on an index: the same filters, counts, orders
//! and extremes over one table with no index and with a hash, a unique and a
//! sorted index.

use std::rc::Rc;
use std::sync::Arc;

use crate::support::test_seams::test_support::filter_field_target::field_target;
use crate::TableManager;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_query_builder::filter::{between, eq, gt, gte, in_, lt, lte};
use shamir_query_builder::select::{count_all, max, min};
use shamir_query_builder::val::lit_u64;
use shamir_query_builder::write::field_dictionary::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::Query;
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::{
    FieldId, NullsOrder, OrderBy, OutputSlot, Pagination, QueryRecord, QueryResult, ReadQuery,
    Select,
};
use shamir_query_types::write::DVal;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_tx::{IsolationLevel, TxContext, TxId};
use shamir_types::types::common::new_map;
use shamir_types::types::value::{InnerValue, QueryValue};

const INDEXES: [&str; 3] = ["hash", "unique", "sorted"];

fn big(value: u64) -> InnerValue {
    match QueryValue::from(value) {
        QueryValue::Big(big) => InnerValue::Big(big),
        _ => InnerValue::Int(value as i64),
    }
}

/// Values distinct under the equality rule, so a unique index takes them all.
pub(super) fn numbers() -> Vec<(&'static str, InnerValue)> {
    vec![
        ("i-5", InnerValue::Int(-5)),
        ("i0", InnerValue::Int(0)),
        ("i2", InnerValue::Int(2)),
        ("i10", InnerValue::Int(10)),
        ("f-0.5", InnerValue::F64(-0.5)),
        ("f1", InnerValue::F64(1.0)),
        ("f2.5", InnerValue::F64(2.5)),
        ("big-low", big(1 << 63)),
        ("big-max", big(u64::MAX)),
    ]
}

/// The numbers, texts of digits and a null; one more row lacks the field.
fn mixed() -> Vec<(&'static str, InnerValue)> {
    let mut rows = numbers();
    rows.push(("s7", InnerValue::Str("7".into())));
    rows.push(("s-max", InnerValue::Str(u64::MAX.to_string())));
    rows.push(("null", InnerValue::Null));
    rows
}

pub(super) async fn table(index: &str, rows: &[(&str, InnerValue)], absent: bool) -> TableManager {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    table_over(data, info, index, rows, absent).await
}

pub(super) async fn table_over(
    data: Arc<dyn Store>,
    info: Arc<dyn Store>,
    index: &str,
    rows: &[(&str, InnerValue)],
    absent: bool,
) -> TableManager {
    let tbl = TableManager::create("data".into(), data, info)
        .await
        .unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let k = interner.touch_ind("k").unwrap().into_key();
    let n = interner.touch_ind("n").unwrap().into_key();
    tbl.interner().persist().await.unwrap();
    match index {
        "hash" => tbl.create_index("n_idx", &["n"]).await.unwrap(),
        "unique" => tbl.create_unique_index("n_idx", &["n"]).await.unwrap(),
        "sorted" => tbl.create_sorted_index("n_idx", &["n"]).await.unwrap(),
        _ => {}
    }
    for (name, value) in rows {
        let mut map = new_map();
        map.insert(k.clone(), InnerValue::Str((*name).into()));
        map.insert(n.clone(), value.clone());
        tbl.insert(&InnerValue::Map(map)).await.unwrap();
    }
    if absent {
        let mut map = new_map();
        map.insert(k, InnerValue::Str("absent".into()));
        tbl.insert(&InnerValue::Map(map)).await.unwrap();
    }
    tbl
}

pub(super) async fn scope(tbl: &TableManager) -> Rc<dyn FieldResolver> {
    let interner = tbl.interner().get().await.unwrap();
    let pairs: Vec<(&str, FieldId)> = ["k", "n"]
        .iter()
        .map(|name| {
            let id = interner.get_ind(name).unwrap().id();
            (*name, FieldId::new(id).unwrap())
        })
        .collect();
    Rc::new(LocalFieldDictionary::from_pairs(pairs).unwrap())
}

pub(super) async fn read(tbl: &TableManager, query: &ReadQuery) -> QueryResult {
    let refs = new_map();
    let ctx = FilterContext::new(tbl.interner().get().await.unwrap(), &refs);
    tbl.read(query, &ctx).await.unwrap()
}

/// `k` of every row; a row of DISTINCT holds it in the first output slot.
pub(super) fn names(result: &QueryResult) -> Vec<String> {
    result
        .records
        .iter()
        .map(|row| match row {
            QueryRecord::Projection(slots, _) => match slots.get(&OutputSlot(0)) {
                Some(DVal::String(name)) => name.clone(),
                other => panic!("not a name: {other:?}"),
            },
            row => row.get_value_str("k").unwrap().to_string(),
        })
        .collect()
}

pub(super) fn index_used(result: &QueryResult) -> Option<&str> {
    result.stats.as_ref()?.index_used.as_deref()
}

fn filters(scope: &dyn FieldResolver) -> Vec<(&'static str, Filter)> {
    let max_text = || lit_u64(u64::MAX);
    let low_text = || lit_u64(1 << 63);
    vec![
        ("eq 1", eq(scope, "n", 1).unwrap()),
        ("eq 10.0", eq(scope, "n", 10.0).unwrap()),
        ("eq '7'", eq(scope, "n", "7").unwrap()),
        ("eq big", eq(scope, "n", max_text()).unwrap()),
        ("eq null", eq(scope, "n", FilterValue::Null).unwrap()),
        (
            "in 1,1.0",
            in_(scope, "n", [FilterValue::Int(1), FilterValue::Float(1.0)]).unwrap(),
        ),
        ("in 2,2,2", in_(scope, "n", [2, 2, 2]).unwrap()),
        (
            "in big twice",
            in_(scope, "n", [max_text(), max_text()]).unwrap(),
        ),
        (
            "in big float and text",
            in_(
                scope,
                "n",
                [FilterValue::Float(9_223_372_036_854_775_808.0), low_text()],
            )
            .unwrap(),
        ),
        ("gt 1", gt(scope, "n", 1).unwrap()),
        ("gt 1.5", gt(scope, "n", 1.5).unwrap()),
        ("gte 0.0", gte(scope, "n", 0.0).unwrap()),
        ("lt 2.5", lt(scope, "n", 2.5).unwrap()),
        ("lt -0.5", lt(scope, "n", -0.5).unwrap()),
        ("lte 5", lte(scope, "n", 5).unwrap()),
        ("gte big", gte(scope, "n", low_text()).unwrap()),
        ("gt big", gt(scope, "n", low_text()).unwrap()),
        ("lt big", lt(scope, "n", max_text()).unwrap()),
        ("between 1.5 100", between(scope, "n", 1.5, 100).unwrap()),
        ("between -10 2.0", between(scope, "n", -10, 2.0).unwrap()),
        ("between 5 big", between(scope, "n", 5, max_text()).unwrap()),
        ("between texts", between(scope, "n", "6", "8").unwrap()),
        ("gte text", gte(scope, "n", "10").unwrap()),
        ("gte null", gte(scope, "n", FilterValue::Null).unwrap()),
        ("gt null", gt(scope, "n", FilterValue::Null).unwrap()),
    ]
}

/// The rows (as a set) and the `count(*)` of one filtered read.
async fn answer(tbl: &TableManager, name: &str) -> (Vec<String>, String) {
    let scope = scope(tbl).await;
    let filter = filters(scope.as_ref())
        .into_iter()
        .find(|(n, _)| *n == name)
        .unwrap()
        .1;
    let select = Query::from("data")
        .with_scope(scope.clone())
        .where_(filter.clone())
        .build()
        .unwrap();
    let count = Query::from("data")
        .with_scope(scope)
        .where_(filter)
        .select([count_all(0)])
        .build()
        .unwrap();
    let mut rows = names(&read(tbl, &select).await);
    rows.sort();
    let count = format!("{:?}", read(tbl, &count).await.records);
    (rows, count)
}

#[tokio::test]
async fn filters_and_counts_do_not_depend_on_an_index() {
    let plain = table("none", &mixed(), true).await;
    let mut indexed = Vec::new();
    for index in INDEXES {
        indexed.push((index, table(index, &mixed(), true).await));
    }
    let cases: Vec<&str> = filters(scope(&plain).await.as_ref())
        .iter()
        .map(|(name, _)| *name)
        .collect();
    let mut wrong = Vec::new();
    for name in cases {
        let expected = answer(&plain, name).await;
        for (index, tbl) in &indexed {
            let got = answer(tbl, name).await;
            if got != expected {
                wrong.push(format!("{index} / {name}: {got:?} != {expected:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The comparison above is not vacuous: the indexes do answer.
#[tokio::test]
async fn the_compared_reads_use_the_indexes() {
    for (index, label) in [("hash", "idx_"), ("sorted", "sorted_idx_")] {
        let tbl = table(index, &mixed(), true).await;
        let scope = scope(&tbl).await;
        let filter = if index == "hash" {
            eq(scope.as_ref(), "n", 1).unwrap()
        } else {
            gt(scope.as_ref(), "n", 1.5).unwrap()
        };
        let query = Query::from("data")
            .with_scope(scope)
            .where_(filter)
            .select([count_all(0)])
            .build()
            .unwrap();
        let result = read(&tbl, &query).await;
        let used = index_used(&result);
        assert!(used.is_some_and(|u| u.starts_with(label)), "{used:?}");
    }
}

async fn extreme(tbl: &TableManager, largest: bool) -> String {
    let scope = scope(tbl).await;
    let item = if largest {
        max(scope.as_ref(), "n", 0).unwrap()
    } else {
        min(scope.as_ref(), "n", 0).unwrap()
    };
    let query = Query::from("data")
        .with_scope(scope)
        .select([item])
        .build()
        .unwrap();
    format!("{:?}", read(tbl, &query).await.records)
}

#[tokio::test]
async fn min_and_max_do_not_depend_on_an_index() {
    // Integer extremes, then float extremes on each side of an integer.
    let floats = vec![
        ("f-7.5", InnerValue::F64(-7.5)),
        ("i1", InnerValue::Int(1)),
        ("f99.5", InnerValue::F64(99.5)),
    ];
    // Nulls are no candidates, wherever a scan meets them.
    let mut null_first = vec![("null", InnerValue::Null)];
    null_first.extend(numbers());
    let mut null_last = numbers();
    null_last.push(("null", InnerValue::Null));
    // The first of two equal extremes answers, of whichever type.
    let int_first = vec![
        ("i-1", InnerValue::Int(-1)),
        ("f-1", InnerValue::F64(-1.0)),
        ("i10", InnerValue::Int(10)),
        ("f10", InnerValue::F64(10.0)),
    ];
    let float_first: Vec<_> = int_first.iter().rev().cloned().collect();
    for (rows, absent) in [
        (numbers(), false),
        (numbers(), true),
        (int_first, false),
        (float_first, false),
        (floats, false),
        (null_first, false),
        (null_last, true),
    ] {
        let plain = table("none", &rows, absent).await;
        let sorted = table("sorted", &rows, absent).await;
        for largest in [false, true] {
            assert_eq!(
                extreme(&sorted, largest).await,
                extreme(&plain, largest).await,
                "largest = {largest}"
            );
        }
    }
}

pub(super) async fn ordered(tbl: &TableManager, desc: bool, pagination: Pagination) -> Vec<String> {
    ordered_with(tbl, desc, None, pagination).await
}

pub(super) async fn ordered_with(
    tbl: &TableManager,
    desc: bool,
    nulls: Option<NullsOrder>,
    pagination: Pagination,
) -> Vec<String> {
    let n = field_target(tbl.interner().get().await.unwrap(), "n");
    let mut order = if desc {
        OrderBy::desc(n)
    } else {
        OrderBy::asc(n)
    };
    order.items[0].nulls = nulls;
    let query = ReadQuery::new("data")
        .order_by(order)
        .pagination(pagination);
    names(&read(tbl, &query).await)
}

#[tokio::test]
async fn order_by_with_a_limit_and_keyset_pages_follow_the_numbers() {
    let plain = table("none", &numbers(), false).await;
    let sorted = table("sorted", &numbers(), false).await;
    let asc = [
        "i-5", "f-0.5", "i0", "f1", "i2", "f2.5", "i10", "big-low", "big-max",
    ];
    for desc in [false, true] {
        let mut expected: Vec<&str> = asc.to_vec();
        if desc {
            expected.reverse();
        }
        for limit in [1, 4, 100] {
            let page = || Pagination::LimitOffset {
                limit: Some(limit),
                offset: 1,
            };
            let want: Vec<&str> = expected
                .iter()
                .copied()
                .skip(1)
                .take(limit as usize)
                .collect();
            assert_eq!(ordered(&plain, desc, page()).await, want);
            assert_eq!(ordered(&sorted, desc, page()).await, want);
        }
    }

    // Seek keys of one type over values of the other.
    let after = |key| Pagination::after(vec![key], Some(3));
    assert_eq!(
        ordered(&sorted, false, after(DVal::Int(1))).await,
        ["i2", "f2.5", "i10"]
    );
    assert_eq!(
        ordered(&sorted, true, after(DVal::Float(2.5))).await,
        ["i2", "f1", "i0"]
    );
    assert_eq!(
        ordered(&sorted, false, after(DVal::Float(9.5))).await,
        ["i10", "big-low", "big-max"]
    );
}

#[tokio::test]
async fn a_keyset_page_in_a_transaction_follows_the_numbers() {
    let tbl = table("sorted", &numbers(), false).await;
    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    let tx = TxContext::new(TxId::new(1), 0, 0, IsolationLevel::Snapshot);
    let query = ReadQuery::new("data")
        .select(Select::fields([field_target(interner, "k")]))
        .order_by(OrderBy::asc(field_target(interner, "n")))
        .pagination(Pagination::after(vec![DVal::Int(1)], Some(3)));
    let result = tbl.read_tx(&query, &ctx, Some(&tx)).await.unwrap();
    let rows = format!("{:?}", result.records);
    let at = |name: &str| rows.find(&format!("\"{name}\""));
    assert_eq!(result.records.len(), 3, "{rows}");
    assert!(at("i2") < at("f2.5") && at("f2.5") < at("i10"), "{rows}");
    assert!(at("i2").is_some(), "{rows}");
}

#[tokio::test]
async fn pages_place_ties_nulls_and_absent_rows_as_a_scan_does() {
    let mut ties = numbers();
    ties.push(("f2", InnerValue::F64(2.0)));
    let mut nulls = ties.clone();
    nulls.insert(0, ("null", InnerValue::Null));
    let limit_offset = |limit, offset| Pagination::LimitOffset {
        limit: Some(limit),
        offset,
    };
    for (rows, absent) in [(ties, false), (nulls, true)] {
        let plain = table("none", &rows, absent).await;
        let sorted = table("sorted", &rows, absent).await;
        for desc in [false, true] {
            for nulls in [None, Some(NullsOrder::First), Some(NullsOrder::Last)] {
                for (limit, offset) in [(1, 0), (4, 0), (2, 6), (100, 0)] {
                    let page = || limit_offset(limit, offset);
                    assert_eq!(
                        ordered_with(&sorted, desc, nulls, page()).await,
                        ordered_with(&plain, desc, nulls, page()).await,
                        "desc {desc}, {nulls:?}, limit {limit}, offset {offset}"
                    );
                }
            }
        }
    }
}

/// A keyset page that reaches the nulls and the absent rows keeps them.
#[tokio::test]
async fn keyset_pages_do_not_lose_rows_without_a_value() {
    let mut rows = numbers();
    rows.push(("null", InnerValue::Null));
    let sorted = table("sorted", &rows, true).await;
    let after = |key, limit| Pagination::after(vec![key], Some(limit));
    assert_eq!(
        ordered(&sorted, false, after(DVal::Int(2), 3)).await,
        ["f2.5", "i10", "big-low"]
    );
    assert_eq!(
        ordered(&sorted, false, after(DVal::Int(10), 10)).await,
        ["big-low", "big-max", "null", "absent"]
    );
    assert_eq!(
        ordered(&sorted, true, after(DVal::Int(2), 10)).await,
        ["f1", "i0", "f-0.5", "i-5"]
    );
    assert_eq!(
        ordered_with(
            &sorted,
            true,
            Some(NullsOrder::Last),
            after(DVal::Int(0), 10)
        )
        .await,
        // A descending keyset orders tied ids downwards.
        ["f-0.5", "i-5", "absent", "null"]
    );
}
