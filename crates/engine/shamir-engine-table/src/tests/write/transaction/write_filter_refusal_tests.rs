//! A write whose filter has no row form is refused before a row is touched.

use crate::support::test_seams::test_support::filter_field_target::field_target;
use crate::TableManager;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_query_builder::dict::LocalFieldDictionary;
use shamir_query_builder::write;
use shamir_query_types::filter::{Cond, Filter, FilterValue};
use shamir_query_types::read::{FieldId, FieldTarget, OutputSlot};
use shamir_query_types::write::DVal;
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_tx::{IsolationLevel, TxContext, TxId};
use shamir_types::access::Actor;
use shamir_types::core::interner::Interner;
use shamir_types::types::common::new_map;
use shamir_types::types::value::InnerValue;
use std::rc::Rc;
use std::sync::Arc;

/// Three rows `{n}`, `n` indexed so an `n = 1 AND ...` plan takes the index.
async fn table() -> TableManager {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let tbl = TableManager::create("t".into(), data, info).await.unwrap();
    let n = tbl
        .interner()
        .get()
        .await
        .unwrap()
        .touch_ind("n")
        .unwrap()
        .into_key();
    tbl.interner().persist().await.unwrap();
    tbl.create_index("n_idx", &["n"]).await.unwrap();
    for value in 1..=3 {
        let mut row = new_map();
        row.insert(n.clone(), InnerValue::Int(value));
        tbl.insert(&InnerValue::Map(row)).await.unwrap();
    }
    tbl
}

/// Each of these matched every row, or could under a negation.
fn refused(interner: &Interner) -> Vec<Filter> {
    let vector = || Filter::VectorSimilarity {
        field: field_target(interner, "n"),
        query: vec![1.0],
        k: 1,
        ef_search: None,
        oversample: None,
    };
    let one = || Filter::Eq {
        field: field_target(interner, "n"),
        value: FilterValue::Int(1),
    };
    let not = |filter| Filter::Not {
        filter: Box::new(filter),
    };
    vec![
        vector(),
        Filter::And {
            filters: vec![one(), vector()],
        },
        Filter::Or {
            filters: vec![one(), vector()],
        },
        not(vector()),
        not(Filter::Eq {
            field: field_target(interner, "n"),
            value: FilterValue::Cond {
                cond: Box::new(Cond::new(
                    vector(),
                    FilterValue::Int(1),
                    FilterValue::Int(2),
                )),
            },
        }),
        Filter::IsNull {
            field: FieldTarget::Output(OutputSlot(0)),
        },
    ]
}

fn assert_untouched<T: std::fmt::Debug>(
    tbl: &TableManager,
    tx: &TxContext,
    result: Result<T, DbError>,
) {
    assert!(matches!(result, Err(DbError::Validation(_))), "{result:?}");
    assert!(!tx.write_set.contains_key(&tbl.table_token()));
}

#[tokio::test]
async fn delete_touches_no_row() {
    let tbl = table().await;
    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    for (at, filter) in refused(interner).into_iter().enumerate() {
        let op = write::delete("t").where_(filter).build().unwrap();
        let mut tx = TxContext::new(
            TxId::new(at as u64 + 1),
            0,
            u64::MAX,
            IsolationLevel::Snapshot,
        );
        let result = tbl
            .execute_delete_tx(&op, &ctx, &mut tx, None, &Actor::System, 0)
            .await;
        assert_untouched(&tbl, &tx, result);
    }
    assert_eq!(tbl.count().await.unwrap(), 3);
}

#[tokio::test]
async fn update_touches_no_row() {
    let tbl = table().await;
    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    let n = FieldId::new(interner.get_ind("n").unwrap().id()).unwrap();
    let scope = Rc::new(LocalFieldDictionary::from_pairs([("n", n)]).unwrap());
    for (at, filter) in refused(interner).into_iter().enumerate() {
        let op = write::update("t")
            .set(write::doc().set_dval("n", DVal::Int(9)))
            .where_(filter)
            .scoped(scope.clone())
            .build()
            .unwrap();
        let mut tx = TxContext::new(
            TxId::new(at as u64 + 1),
            0,
            u64::MAX,
            IsolationLevel::Snapshot,
        );
        let result = tbl
            .execute_update_tx(&op, &ctx, &mut tx, None, &Actor::System, 0)
            .await;
        assert_untouched(&tbl, &tx, result);
    }
}

#[tokio::test]
async fn delete_with_blank_fts_query_removes_nothing() {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let tbl = TableManager::create("docs".into(), data, info)
        .await
        .unwrap();
    let body = tbl
        .interner()
        .get()
        .await
        .unwrap()
        .touch_ind("body")
        .unwrap()
        .into_key();
    tbl.interner().persist().await.unwrap();
    for text in ["hello world", "second row"] {
        let mut row = new_map();
        row.insert(body.clone(), InnerValue::Str(text.into()));
        tbl.insert(&InnerValue::Map(row)).await.unwrap();
    }
    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    let op = write::delete("docs")
        .where_(Filter::Fts {
            field: field_target(interner, "body"),
            query: "   ".into(),
            mode: "and".into(),
            limit: None,
        })
        .build()
        .unwrap();
    let mut tx = TxContext::new(TxId::new(1), 0, u64::MAX, IsolationLevel::Snapshot);
    let result = tbl
        .execute_delete_tx(&op, &ctx, &mut tx, None, &Actor::System, 0)
        .await
        .unwrap();
    assert_eq!(result.affected, 0);
    assert_eq!(tbl.count().await.unwrap(), 2);
}
