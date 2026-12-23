//! Numeric row-contract record ids must stay present and aligned after
//! ORDER BY / pagination and across collecting and index read paths.
//!
//! Under `ResultEncoding::Id`, a SELECT projection is a slot-keyed
//! `QueryRecord::Projection` whose carrier keeps the source `RecordId` of the
//! row it was projected from. These tests pin that contract for plain
//! collecting scans, regular index scans, sorted-index scans, and the
//! covering-index range path.

use crate::support::test_seams::test_support::filter_field_target::field_target;
use crate::TableManager;
use shamir_collections::TFxMap;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_query_types::batch::ResultEncoding;
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::select::Select;
use shamir_query_types::read::{
    OrderBy, OutputSlot, QueryRecord, ReadQuery, SelectExpr, SelectExprValue, SelectItem,
};
use shamir_query_types::write::DVal;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_tx::{MvccStore, RepoTxGate};
use shamir_types::core::interner::InternerKey;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use std::sync::Arc;

async fn make_plain_table() -> TableManager {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    TableManager::create("t".into(), data, info).await.unwrap()
}

async fn field_keys(tbl: &TableManager, names: &[&str]) -> Vec<InternerKey> {
    let interner = tbl.interner().get().await.unwrap();
    let keys: Vec<InternerKey> = names
        .iter()
        .map(|name| interner.touch_ind(*name).unwrap().into_key())
        .collect();
    tbl.interner().persist().await.unwrap();
    keys
}

async fn insert_fields(tbl: &TableManager, fields: Vec<(InternerKey, InnerValue)>) -> RecordId {
    let mut map = new_map();
    for (key, value) in fields {
        map.insert(key, value);
    }
    tbl.insert(&InnerValue::Map(map)).await.unwrap()
}

fn row_id(record: &QueryRecord) -> Option<RecordId> {
    match record {
        QueryRecord::Projection(_, id) | QueryRecord::Full(_, id) | QueryRecord::Result(_, id) => {
            *id
        }
        _ => None,
    }
}

fn slot_dval(record: &QueryRecord, slot: u64) -> Option<&DVal> {
    match record {
        QueryRecord::Projection(slots, _) => slots.get(&OutputSlot(slot)),
        _ => None,
    }
}

fn int_slot(record: &QueryRecord, slot: u64) -> Option<i64> {
    match slot_dval(record, slot) {
        Some(DVal::Int(value)) => Some(*value),
        _ => None,
    }
}

fn str_slot(record: &QueryRecord, slot: u64) -> Option<&str> {
    match slot_dval(record, slot) {
        Some(DVal::String(value)) => Some(value.as_str()),
        _ => None,
    }
}

fn score_and_id_pairs(records: &[QueryRecord]) -> Vec<(i64, Option<RecordId>)> {
    records
        .iter()
        .map(|row| {
            assert!(
                matches!(row, QueryRecord::Projection(_, Some(_))),
                "expected id-carrying Projection row, got {row:?}"
            );
            (
                int_slot(row, 0).expect("expected Int at output slot 0"),
                row_id(row),
            )
        })
        .collect()
}

/// Top-K heap and full-sort fallback must both carry ids aligned after DESC
/// ordering, offset, and limit.
#[tokio::test]
async fn numeric_collecting_order_by_pagination_keeps_aligned_ids() {
    let tbl = make_plain_table().await;
    let keys = field_keys(&tbl, &["score", "label"]).await;
    let mut score_to_id = TFxMap::default();
    for (score, label) in [(10_i64, "a"), (30, "c"), (20, "b")] {
        let id = insert_fields(
            &tbl,
            vec![
                (keys[0].clone(), InnerValue::Int(score)),
                (keys[1].clone(), InnerValue::Str(label.to_owned())),
            ],
        )
        .await;
        score_to_id.insert(score, id);
    }

    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    // ORDER BY DESC over 30,20,10 with LIMIT 2 OFFSET 1 → [20, 10].
    let topk_query = ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "score")]))
        .order_by(OrderBy::desc(field_target(interner, "score")))
        .limit(2)
        .offset(1);
    let topk_result = tbl
        .read_with_encoding(&topk_query, &ctx, ResultEncoding::Id)
        .await
        .unwrap();
    assert_eq!(
        score_and_id_pairs(&topk_result.records),
        vec![(20, Some(score_to_id[&20])), (10, Some(score_to_id[&10]))],
        "top-K heap rows must keep ids aligned after skip+take"
    );

    // OFFSET-only (no finite limit) takes the full-sort fallback path.
    let fallback_query = ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "score")]))
        .order_by(OrderBy::desc(field_target(interner, "score")))
        .offset(1);
    let fallback_result = tbl
        .read_with_encoding(&fallback_query, &ctx, ResultEncoding::Id)
        .await
        .unwrap();
    assert_eq!(
        score_and_id_pairs(&fallback_result.records),
        vec![(20, Some(score_to_id[&20])), (10, Some(score_to_id[&10]))],
        "full-sort fallback rows must keep ids aligned after pagination"
    );
}

/// A computed SELECT expression routed through the collecting path must still
/// emit slot-keyed Projection rows carrying aligned record ids.
#[tokio::test]
async fn numeric_collecting_expression_select_keeps_ids() {
    let tbl = make_plain_table().await;
    let keys = field_keys(&tbl, &["age"]).await;
    let mut age_to_id = TFxMap::default();
    for age in [20_i64, 30, 40] {
        let id = insert_fields(&tbl, vec![(keys[0].clone(), InnerValue::Int(age))]).await;
        age_to_id.insert(age, id);
    }

    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    let select = Select {
        items: vec![SelectItem::Expression {
            expr: SelectExpr::Add {
                left: Box::new(SelectExpr::Field {
                    path: field_target(interner, "age"),
                }),
                right: Box::new(SelectExpr::Literal {
                    value: SelectExprValue::Int(1),
                }),
            },
            alias: OutputSlot(0),
        }],
        distinct: false,
    };
    let query = ReadQuery::new("t").select(select);
    let result = tbl
        .read_with_encoding(&query, &ctx, ResultEncoding::Id)
        .await
        .unwrap();

    assert_eq!(result.records.len(), 3, "one row per inserted age");
    for row in &result.records {
        assert!(
            matches!(row, QueryRecord::Projection(_, Some(_))),
            "expected id-carrying Projection row, got {row:?}"
        );
        let bumped = int_slot(row, 0).expect("slot 0 expression value");
        let age = bumped - 1;
        assert_eq!(
            row_id(row),
            Some(age_to_id[&age]),
            "bumped value {bumped} must map back to the inserted age {age}"
        );
    }
}

/// Regular index-scan path with ORDER BY + LIMIT (and OFFSET) must pair each
/// returned score with its own record id.
#[tokio::test]
async fn numeric_index_scan_order_by_pagination_pairs_ids() {
    let tbl = make_plain_table().await;
    let keys = field_keys(&tbl, &["kind", "score"]).await;
    let mut score_to_id = TFxMap::default();
    for score in [30_i64, 10, 20] {
        let id = insert_fields(
            &tbl,
            vec![
                (keys[0].clone(), InnerValue::Str("x".to_owned())),
                (keys[1].clone(), InnerValue::Int(score)),
            ],
        )
        .await;
        score_to_id.insert(score, id);
    }
    tbl.create_index("kind_idx", &["kind"]).await.unwrap();

    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    let limit_query = ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "score")]))
        .filter(Filter::Eq {
            field: field_target(interner, "kind"),
            value: FilterValue::String("x".into()),
        })
        .order_by(OrderBy::asc(field_target(interner, "score")))
        .limit(2);
    let limit_result = tbl
        .read_with_encoding(&limit_query, &ctx, ResultEncoding::Id)
        .await
        .unwrap();
    assert_eq!(
        score_and_id_pairs(&limit_result.records),
        vec![(10, Some(score_to_id[&10])), (20, Some(score_to_id[&20]))],
        "index-scan LIMIT 2 must pair scores 10 and 20 with their ids"
    );

    let offset_query = ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "score")]))
        .filter(Filter::Eq {
            field: field_target(interner, "kind"),
            value: FilterValue::String("x".into()),
        })
        .order_by(OrderBy::asc(field_target(interner, "score")))
        .offset(1)
        .limit(2);
    let offset_result = tbl
        .read_with_encoding(&offset_query, &ctx, ResultEncoding::Id)
        .await
        .unwrap();
    assert_eq!(
        score_and_id_pairs(&offset_result.records),
        vec![(20, Some(score_to_id[&20])), (30, Some(score_to_id[&30]))],
        "index-scan OFFSET 1 LIMIT 2 must pair scores 20 and 30 with their ids"
    );
}

/// Sorted-index range scan with ORDER BY DESC must retain aligned ids with
/// and without a finite limit.
#[tokio::test]
async fn numeric_sorted_index_scan_order_by_pairs_ids() {
    let tbl = make_plain_table().await;
    tbl.create_sorted_index("score_idx", &["score"])
        .await
        .unwrap();
    let keys = field_keys(&tbl, &["score"]).await;
    let mut score_to_id = TFxMap::default();
    for score in [30_i64, 10, 20] {
        let id = insert_fields(&tbl, vec![(keys[0].clone(), InnerValue::Int(score))]).await;
        score_to_id.insert(score, id);
    }

    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    let limit_query = ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "score")]))
        .filter(Filter::Gte {
            field: field_target(interner, "score"),
            value: FilterValue::Int(0),
        })
        .order_by(OrderBy::desc(field_target(interner, "score")))
        .limit(2);
    let limit_result = tbl
        .read_with_encoding(&limit_query, &ctx, ResultEncoding::Id)
        .await
        .unwrap();
    assert_eq!(
        score_and_id_pairs(&limit_result.records),
        vec![(30, Some(score_to_id[&30])), (20, Some(score_to_id[&20]))],
        "sorted-index scan LIMIT 2 must return DESC scores with aligned ids"
    );

    let all_query = ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "score")]))
        .filter(Filter::Gte {
            field: field_target(interner, "score"),
            value: FilterValue::Int(0),
        })
        .order_by(OrderBy::desc(field_target(interner, "score")));
    let all_result = tbl
        .read_with_encoding(&all_query, &ctx, ResultEncoding::Id)
        .await
        .unwrap();
    assert_eq!(
        score_and_id_pairs(&all_result.records),
        vec![
            (30, Some(score_to_id[&30])),
            (20, Some(score_to_id[&20])),
            (10, Some(score_to_id[&10])),
        ],
        "unlimited sorted-index scan must keep every id paired with its score"
    );
}

/// Covering-index range read returns slot-keyed Projection rows whose ids
/// match the inserted email values.
#[tokio::test]
async fn numeric_covering_range_returns_row_ids() {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let base = TableManager::create("t".into(), Arc::clone(&data), Arc::clone(&info))
        .await
        .unwrap();
    let gate = Arc::new(RepoTxGate::fresh());
    let mvcc = Arc::new(MvccStore::new(history, Arc::clone(&gate)));
    let tbl = base.with_mvcc_store(Arc::clone(&mvcc));

    tbl.create_sorted_index_with_include("score_idx", &["score"], vec![vec!["email".to_string()]])
        .await
        .unwrap();

    let keys = field_keys(&tbl, &["score", "email"]).await;
    let mut email_to_id = TFxMap::default();
    for (score, email) in [(10_i64, "e10"), (30, "e30"), (20, "e20")] {
        let id = insert_fields(
            &tbl,
            vec![
                (keys[0].clone(), InnerValue::Int(score)),
                (keys[1].clone(), InnerValue::Str(email.to_owned())),
            ],
        )
        .await;
        email_to_id.insert(email.to_owned(), id);
    }

    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    let query = ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "email")]))
        .filter(Filter::Between {
            field: field_target(interner, "score"),
            from: FilterValue::Int(15),
            to: FilterValue::Int(35),
        });
    let result = tbl
        .read_with_encoding(&query, &ctx, ResultEncoding::Id)
        .await
        .unwrap();

    assert_eq!(result.records.len(), 2, "only scores 15..=35 match");
    let mut got: Vec<(String, Option<RecordId>)> = result
        .records
        .iter()
        .map(|row| {
            assert!(
                matches!(row, QueryRecord::Projection(_, Some(_))),
                "expected id-carrying Projection row, got {row:?}"
            );
            (
                str_slot(row, 0).expect("slot 0 email").to_owned(),
                row_id(row),
            )
        })
        .collect();
    got.sort();

    let mut expected = vec![
        ("e20".to_owned(), Some(email_to_id["e20"])),
        ("e30".to_owned(), Some(email_to_id["e30"])),
    ];
    expected.sort();
    assert_eq!(got, expected, "covering range rows must carry aligned ids");
}
