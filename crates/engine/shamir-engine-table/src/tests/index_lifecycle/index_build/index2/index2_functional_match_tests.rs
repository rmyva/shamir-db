//! A functional index answers for its own function only.

use std::sync::Arc;

use shamir_engine_query::query::filter::FilterContext;
use shamir_query_builder::write::field_dictionary::LocalFieldDictionary;
use shamir_query_builder::{ddl, filter as qf, Query};
use shamir_query_types::batch::BatchOp;
use shamir_query_types::read::FieldId;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::types::common::new_map;
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::TableManager;

/// Rows "Ann", "Bo" and one without a name, with one index per function.
async fn people(functions: &[&str]) -> (TableManager, LocalFieldDictionary) {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let table = TableManager::create("people".into(), data, info)
        .await
        .unwrap();
    for name in [Some("Ann"), Some("Bo"), None] {
        let interner = table.interner().get().await.unwrap();
        let mut row = new_map();
        let age = interner.touch_ind("age").unwrap().into_key();
        row.insert(age, InnerValue::Int(1));
        let key = interner.touch_ind("name").unwrap().into_key();
        if let Some(name) = name {
            row.insert(key, InnerValue::Str(name.into()));
        }
        table.interner().persist().await.unwrap();
        table.insert(&InnerValue::Map(row)).await.unwrap();
    }
    let interner = table.interner().get().await.unwrap();
    let id = FieldId::new(interner.get_ind("name").unwrap().id()).unwrap();
    let scope = LocalFieldDictionary::from_pairs([("name", id)]).unwrap();
    for function in functions {
        let BatchOp::CreateIndex(op) = ddl::create_index(format!("by_{function}"), "people")
            .field("name")
            .index_type("functional")
            .functional_op(*function)
            .build(&scope)
            .unwrap()
        else {
            panic!("expected CREATE INDEX")
        };
        table.create_index_v2(&op).await.unwrap();
    }
    (table, scope)
}

/// Rows found by `function(name) = value`, and whether an index answered.
async fn found(functions: &[&str], function: &str, value: QueryValue) -> (usize, bool) {
    let (table, scope) = people(functions).await;
    let interner = table.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    let mut query = Query::from("people").build().unwrap();
    query.r#where = Some(qf::computed(&scope, function, "name", "eq", value).unwrap());
    let result = table.read(&query, &ctx).await.unwrap();
    let indexed = result.stats.unwrap().index_used.is_some();
    (result.records.len(), indexed)
}

fn text(value: &str) -> QueryValue {
    QueryValue::Str(value.into())
}

#[tokio::test]
async fn another_function_is_not_answered_by_the_index() {
    assert_eq!(found(&["lower"], "lower", text("ann")).await, (1, true));
    assert_eq!(found(&["lower"], "upper", text("ANN")).await, (1, false));
    let two = QueryValue::Int(2);
    assert_eq!(found(&["lower"], "length", two).await, (1, false));
}

#[tokio::test]
async fn each_of_two_indexes_answers_for_its_function() {
    let both = ["lower", "upper"];
    assert_eq!(found(&both, "lower", text("bo")).await, (1, true));
    assert_eq!(found(&both, "upper", text("BO")).await, (1, true));
}

/// The index stores a missing name as null; the scan does not match it, and
/// the answer must not depend on the index.
#[tokio::test]
async fn null_is_answered_alike_with_and_without_the_index() {
    let scanned = found(&[], "lower", QueryValue::Null).await;
    let indexed = found(&["lower"], "lower", QueryValue::Null).await;
    assert_eq!(indexed, scanned);
}
