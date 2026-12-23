//! ORDER BY over a grouping slot that the SELECT does not repeat.

use std::sync::Arc;

use shamir_query_types::read::{
    FieldId, FieldTarget, GroupBy, IdPath, OrderBy, OutputSlot, QueryRecord, ReadQuery, Select,
    SelectItem,
};
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_types::types::common::new_map;
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::query::filter::FilterContext;
use crate::table::TableManager;

/// Table with one row per `g` in 1..=3 and the path of `g`.
async fn setup() -> (TableManager, IdPath) {
    let table = TableManager::create(
        "rows".into(),
        Arc::new(InMemoryStore::new()),
        Arc::new(InMemoryStore::new()),
    )
    .await
    .unwrap();
    let interner = table.interner().get().await.unwrap();
    let key = interner.touch_ind("g").unwrap().into_key();
    let path = IdPath::new(vec![FieldId::new(key.id()).unwrap()]).unwrap();
    for g in [2, 1, 3] {
        let mut row = new_map();
        row.insert(key.clone(), InnerValue::Int(g));
        table.insert(&InnerValue::Map(row)).await.unwrap();
    }
    (table, path)
}

/// `SELECT <items> GROUP BY g (as slot group_slot) ORDER BY <slot> DESC`.
fn query(path: &IdPath, items: Vec<SelectItem>, group_slot: u64) -> ReadQuery {
    let mut query = ReadQuery::new("rows");
    query.select = Select {
        items,
        distinct: false,
    };
    query.group_by = Some(GroupBy {
        fields: vec![path.clone()],
        having: None,
        output_slots: vec![OutputSlot(group_slot)],
    });
    query.order_by = Some(OrderBy::desc(FieldTarget::Output(OutputSlot(group_slot))));
    query
}

/// Groups come out ascending by key, so only a working sort reverses them.
#[tokio::test]
async fn unselected_grouping_slot_orders_the_groups() {
    let (table, path) = setup().await;
    let interner = table.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    let query = query(
        &path,
        vec![SelectItem::CountAll {
            alias: OutputSlot(0),
        }],
        1,
    );

    let result = table.read(&query, &ctx).await.unwrap();
    let keys: Vec<QueryValue> = result
        .records
        .iter()
        .map(|record| match record {
            QueryRecord::Direct(row) => row["g"].clone(),
            other => panic!("direct row expected, got {other:?}"),
        })
        .collect();
    assert_eq!(
        keys,
        [QueryValue::Int(3), QueryValue::Int(2), QueryValue::Int(1)]
    );
}

/// A second slot for an already selected field cannot be told apart by label.
#[tokio::test]
async fn grouping_slot_repeating_a_selected_field_is_refused() {
    let (table, path) = setup().await;
    let interner = table.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    let query = query(
        &path,
        vec![SelectItem::Field {
            path: FieldTarget::Source(path.clone()),
            alias: OutputSlot(0),
        }],
        1,
    );

    match table.read(&query, &ctx).await {
        Err(DbError::Validation(message)) => {
            assert!(message.contains("ORDER BY output slot 1"), "{message}")
        }
        other => panic!("expected a validation refusal, got {other:?}"),
    }
}
