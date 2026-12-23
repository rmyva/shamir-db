//! Snapshot keyset pagination over unsigned Big sort values must not skip
//! rows when the seek key is Big/uint or a signed Int at the boundary.

use crate::support::test_seams::test_support::filter_field_target::field_target;
use crate::TableManager;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_query_types::read::{
    FieldId, OrderBy, OutputSlot, Pagination, QueryRecord, ReadQuery, Select,
};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::write::DVal;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};
use shamir_tx::{IsolationLevel, TxContext, TxId};
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use std::sync::Arc;

async fn make_table_with_big_scores() -> TableManager {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let tbl = TableManager::create("t".into(), data, info).await.unwrap();

    let interner = tbl.interner().get().await.unwrap();
    let score_id = interner.touch_ind("score").unwrap().into_key().id();
    tbl.interner().persist().await.unwrap();

    let score_field = FieldId::new(score_id).expect("nonzero field id");
    for value in [u64::MAX - 5, u64::MAX - 2, u64::MAX] {
        let id = RecordId::new();
        let mut map = new_map();
        map.insert(score_field, DVal::Uint(value));
        let bytes = bytes::Bytes::from(wire_encode(&DVal::Map(map)).unwrap());
        tbl.data_store()
            .set(RecordKey::from_slice(id.as_bytes()), bytes)
            .await
            .unwrap();
    }
    tbl
}

fn slot0_big_u64(row: &QueryRecord) -> u64 {
    match row {
        QueryRecord::Projection(slots, Some(_)) => match slots.get(&OutputSlot(0)) {
            Some(DVal::Uint(value)) => *value,
            other => panic!("expected slot 0 Uint, got {other:?}"),
        },
        other => panic!("expected id-carrying Projection row, got {other:?}"),
    }
}

#[tokio::test]
async fn snapshot_keyset_big_seek_does_not_skip_big_rows() {
    let tbl = make_table_with_big_scores().await;

    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    let tx = TxContext::new(TxId::new(1), 0, 0, IsolationLevel::Snapshot);

    let query = ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "score")]))
        .order_by(OrderBy::asc(field_target(interner, "score")))
        .pagination(Pagination::after(vec![DVal::Uint(u64::MAX - 4)], Some(10)));
    let result = tbl.read_tx(&query, &ctx, Some(&tx)).await.unwrap();

    assert_eq!(
        result.records.len(),
        2,
        "rows strictly after the uint seek key must not be skipped"
    );
    let values: Vec<u64> = result.records.iter().map(slot0_big_u64).collect();
    assert_eq!(
        values,
        vec![u64::MAX - 2, u64::MAX],
        "only the two Big rows strictly after the seek key are returned"
    );

    let int_seek = ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "score")]))
        .order_by(OrderBy::asc(field_target(interner, "score")))
        .pagination(Pagination::after(vec![DVal::Int(i64::MAX)], Some(10)));
    let all_big = tbl.read_tx(&int_seek, &ctx, Some(&tx)).await.unwrap();
    let values: Vec<u64> = all_big.records.iter().map(slot0_big_u64).collect();
    assert_eq!(
        values,
        vec![u64::MAX - 5, u64::MAX - 2, u64::MAX],
        "Big/uint sort values come after every signed Int"
    );
}
