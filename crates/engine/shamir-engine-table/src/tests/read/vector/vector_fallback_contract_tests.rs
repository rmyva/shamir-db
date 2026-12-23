//! A vector predicate no vector index answers is refused: a scan cannot
//! evaluate it. The same for the other filters without a row form.

use crate::support::test_seams::test_support::filter_field_target::field_target;
use crate::TableManager;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::select::Select;
use shamir_query_types::read::{FieldTarget, OutputSlot, ReadQuery};
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::core::interner::Interner;
use shamir_types::types::common::new_map;
use shamir_types::types::value::InnerValue;
use std::sync::Arc;

async fn make_table() -> TableManager {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let tbl = TableManager::create("t".into(), data, info).await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let embedding_key = interner.touch_ind("embedding").unwrap().into_key();
    let city_key = interner.touch_ind("city").unwrap().into_key();
    tbl.interner().persist().await.unwrap();
    for city in ["NYC", "LA"] {
        let embedding = InnerValue::List(vec![InnerValue::F64(1.0), InnerValue::F64(0.0)]);
        let mut row = new_map();
        row.insert(embedding_key.clone(), embedding);
        row.insert(city_key.clone(), InnerValue::Str(city.to_owned()));
        tbl.insert(&InnerValue::Map(row)).await.unwrap();
    }
    tbl
}

fn vector(interner: &Interner) -> Filter {
    Filter::VectorSimilarity {
        field: field_target(interner, "embedding"),
        query: vec![1.0, 0.0],
        k: 5,
        ef_search: None,
        oversample: None,
    }
}

fn nyc(interner: &Interner) -> Filter {
    Filter::Eq {
        field: field_target(interner, "city"),
        value: FilterValue::String("NYC".into()),
    }
}

async fn assert_refused(tbl: &TableManager, filter: Filter, count_total: bool, needle: &str) {
    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    let query = ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "city")]))
        .filter(filter.clone())
        .count_total(count_total);
    match tbl.read(&query, &ctx).await {
        Err(DbError::Validation(message)) => assert!(message.contains(needle), "{message}"),
        other => panic!("{filter:?}: expected a refusal, got {other:?}"),
    }
}

#[tokio::test]
async fn vector_search_without_an_index_is_refused() {
    let tbl = make_table().await;
    let interner = tbl.interner().get().await.unwrap();
    let filtered = Filter::And {
        filters: vec![vector(interner), nyc(interner)],
    };
    for count_total in [false, true] {
        assert_refused(&tbl, vector(interner), count_total, "ready vector index").await;
        assert_refused(&tbl, filtered.clone(), count_total, "ready vector index").await;
    }
}

#[tokio::test]
async fn vector_predicate_outside_a_vector_shape_is_refused() {
    let tbl = make_table().await;
    let interner = tbl.interner().get().await.unwrap();
    let v = || vector(interner);
    let shapes = [
        Filter::Or {
            filters: vec![v(), nyc(interner)],
        },
        Filter::Not {
            filter: Box::new(v()),
        },
        Filter::And {
            filters: vec![v(), v()],
        },
        Filter::And {
            filters: vec![
                v(),
                Filter::Not {
                    filter: Box::new(v()),
                },
            ],
        },
    ];
    for filter in shapes {
        assert_refused(&tbl, filter, false, "vector similarity has no per-row form").await;
    }
}

#[tokio::test]
async fn filters_without_a_row_form_are_refused() {
    let tbl = make_table().await;
    let output = Filter::IsNull {
        field: FieldTarget::Output(OutputSlot(0)),
    };
    assert_refused(&tbl, output, false, "selected output").await;
    let identity = Filter::Not {
        filter: Box::new(Filter::IsNull {
            field: FieldTarget::RecordIdentity,
        }),
    };
    assert_refused(&tbl, identity, false, "record id").await;
}
