//! A sorted index loaded from disk still answers pages; a scan sorts by
//! unselected fields and `min`/`max` skip nulls.

use std::sync::Arc;

use super::index_parity_tests::{
    index_used, names, numbers, ordered, ordered_with, read, scope, table, table_over,
};
use crate::support::test_seams::test_support::filter_field_target::field_target;
use crate::TableManager;
use shamir_query_builder::filter::gt;
use shamir_query_builder::select::{field, max, min};
use shamir_query_builder::Query;
use shamir_query_types::read::{NullsOrder, OrderBy, Pagination, ReadQuery, Select};
use shamir_query_types::write::DVal;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

/// A table with a sorted index, closed and opened again over the same stores.
async fn reopened(rows: &[(&str, InnerValue)], absent: bool) -> TableManager {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    drop(table_over(Arc::clone(&data), Arc::clone(&info), "sorted", rows, absent).await);
    TableManager::create("data".into(), data, info)
        .await
        .unwrap()
}

async fn page(tbl: &TableManager, desc: bool, pagination: Pagination) -> (Vec<String>, String) {
    let n = field_target(tbl.interner().get().await.unwrap(), "n");
    let order = if desc {
        OrderBy::desc(n)
    } else {
        OrderBy::asc(n)
    };
    let result = read(
        tbl,
        &ReadQuery::new("data")
            .order_by(order)
            .pagination(pagination),
    )
    .await;
    let used = index_used(&result).unwrap_or_default().to_string();
    (names(&result), used)
}

fn limit(limit: u64) -> Pagination {
    Pagination::LimitOffset {
        limit: Some(limit),
        offset: 0,
    }
}

#[tokio::test]
async fn a_loaded_index_is_counted_for_descending_and_short_pages() {
    let asc = vec![
        "i-5", "f-0.5", "i0", "f1", "i2", "f2.5", "i10", "big-low", "big-max",
    ];
    let cases = [
        (true, limit(3), vec!["big-max", "big-low", "i10"]),
        (false, limit(100), asc),
        (
            false,
            Pagination::after(vec![DVal::Int(10)], Some(10)),
            vec!["big-low", "big-max"],
        ),
    ];
    for (desc, pagination, want) in cases {
        let loaded = reopened(&numbers(), false).await;
        let (rows, used) = page(&loaded, desc, pagination).await;
        assert_eq!(rows, want);
        assert!(used.starts_with("sorted_idx_"), "{used:?}");
    }
}

#[tokio::test]
async fn a_loaded_index_over_rows_without_a_value_is_not_proven() {
    let mut rows = numbers();
    rows.push(("null", InnerValue::Null));
    let plain = table("none", &rows, true).await;
    let loaded = reopened(&rows, true).await;
    for (desc, size) in [(true, 3), (false, 100), (true, 3)] {
        let (got, used) = page(&loaded, desc, limit(size)).await;
        assert_eq!(got, page(&plain, desc, limit(size)).await.0);
        assert!(!used.starts_with("sorted_idx_"), "{used:?}");
    }
}

#[tokio::test]
async fn a_row_without_a_value_beats_a_count() {
    let loaded = reopened(&numbers(), false).await;
    let indexes = loaded.sorted_indexes();
    let name = indexes.iter_indexes()[0].name_interned;
    assert!(indexes.row_proof_open(name));
    // As a transaction staged before the count would plan it.
    indexes
        .plan_record_created(&RecordId::new(), &InnerValue::Map(new_map()), 0)
        .unwrap();
    indexes.record_row_count(name, true, 0);
    assert!(!indexes.holds_every_row(name));
}

#[tokio::test]
async fn a_rename_onto_a_dropped_name_does_not_inherit_its_proof() {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    drop(
        table_over(
            Arc::clone(&data),
            Arc::clone(&info),
            "sorted",
            &numbers(),
            true,
        )
        .await,
    );
    // Loaded, so `n_idx` has no proof.
    let tbl = TableManager::create("data".into(), data, info)
        .await
        .unwrap();
    tbl.create_sorted_index("other_idx", &["k"]).await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let other = interner.get_ind("other_idx").unwrap().id();
    assert!(tbl.sorted_indexes().holds_every_row(other));
    assert!(tbl.drop_sorted_index("other_idx", None).await.unwrap());
    tbl.rename_index("n_idx", "other_idx", None).await.unwrap();
    assert!(!tbl.sorted_indexes().holds_every_row(other));
    // Rows without `n` are still answered.
    let (rows, _) = page(&tbl, false, limit(100)).await;
    assert_eq!(rows.len(), numbers().len() + 1);
}

#[tokio::test]
async fn a_scan_orders_by_a_field_the_select_omits() {
    let mut rows = numbers();
    rows.reverse();
    let tbl = table("none", &rows, false).await;
    let interner = tbl.interner().get().await.unwrap();
    let selected = |desc: bool, distinct: bool, pagination: Pagination| {
        let n = field_target(interner, "n");
        let mut query = ReadQuery::new("data")
            .select(Select::fields([field_target(interner, "k")]))
            .order_by(if desc {
                OrderBy::desc(n)
            } else {
                OrderBy::asc(n)
            })
            .pagination(pagination);
        query.select.distinct = distinct;
        query
    };
    for desc in [false, true] {
        for distinct in [false, true] {
            for pagination in [Pagination::None, limit(4)] {
                let got = names(&read(&tbl, &selected(desc, distinct, pagination.clone())).await);
                assert_eq!(
                    got,
                    ordered(&tbl, desc, pagination).await,
                    "desc {desc}, distinct {distinct}"
                );
            }
        }
    }
    // NULLS placement still follows the stored value.
    let mut rows = numbers();
    rows.push(("null", InnerValue::Null));
    let tbl = table("none", &rows, false).await;
    let first = ordered_with(&tbl, false, Some(NullsOrder::First), limit(1)).await;
    assert_eq!(first, ["null"]);
}

#[tokio::test]
async fn distinct_holds_on_a_sorted_range_scan() {
    let rows = [
        ("a", InnerValue::Int(1)),
        ("a", InnerValue::Int(2)),
        ("b", InnerValue::Int(3)),
    ];
    let sorted = table("sorted", &rows, false).await;
    let scope = scope(&sorted).await;
    let mut query = Query::from("data")
        .with_scope(scope.clone())
        .where_(gt(scope.as_ref(), "n", 0).unwrap())
        .select([field(scope.as_ref(), "k").unwrap()])
        .build()
        .unwrap();
    query.select.distinct = true;
    assert_eq!(read(&sorted, &query).await.records.len(), 2);
}

#[tokio::test]
async fn min_and_max_of_groups_skip_nulls() {
    let rows = [
        ("g", InnerValue::Null),
        ("g", InnerValue::Int(5)),
        ("g", InnerValue::Int(9)),
        ("h", InnerValue::Null),
    ];
    for index in ["none", "sorted"] {
        let tbl = table(index, &rows, false).await;
        let scope = scope(&tbl).await;
        let query = Query::from("data")
            .with_scope(scope.clone())
            .select([
                field(scope.as_ref(), "k").unwrap(),
                min(scope.as_ref(), "n", 0).unwrap(),
                max(scope.as_ref(), "n", 0).unwrap(),
            ])
            .group_by("k")
            .build()
            .unwrap();
        let result = read(&tbl, &query).await;
        let got: Vec<String> = result
            .records
            .iter()
            .map(|row| {
                format!(
                    "{:?} {:?} {:?}",
                    row.get_value_owned("k"),
                    row.get_value_owned("min_n"),
                    row.get_value_owned("max_n")
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                "Some(Str(\"g\")) Some(Int(5)) Some(Int(9))",
                "Some(Str(\"h\")) Some(Null) Some(Null)",
            ],
            "{index}"
        );
    }
}
