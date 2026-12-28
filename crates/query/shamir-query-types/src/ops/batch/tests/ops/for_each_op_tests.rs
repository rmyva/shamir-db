//! Serde round-trip + dispatch tests for [`ForEachOp`] (Epic04/B, #653).

use shamir_collections::TMap;
use shamir_types::mpack;

use crate::batch::{BatchLimits, BatchOp, BatchRequest, ForEachOp};
use crate::filter::FilterValue;
use crate::read::{BindingSlot, FieldId, NavStep, OpSlot};
use crate::wire::codec::{wire_decode, wire_encode};

fn empty_inner_batch() -> BatchRequest {
    BatchRequest::default()
        .with_id(1)
        .with_name(None)
        .with_transactional(false)
        .with_isolation(None)
        .with_visibility_wait(None)
        .with_durability(None)
        .with_index_visibility(None)
        .with_queries(TMap::default())
        .with_return_all(true)
        .with_return_only(None)
        .with_limits(BatchLimits::default())
        .with_interner_epochs(TMap::default())
        .with_scopes(Vec::new())
}

fn loop_op() -> BatchOp {
    BatchOp::ForEach(ForEachOp {
        over: FilterValue::query_ref_with_path(
            OpSlot(0),
            vec![NavStep::All, NavStep::Field(FieldId::new(1).unwrap())],
        ),
        bind_row: BindingSlot(0),
        batch: empty_inner_batch(),
    })
}

#[test]
fn for_each_numeric_wire_roundtrip() {
    let op = loop_op();
    let bytes = wire_encode(&op).unwrap();
    let back: BatchOp = wire_decode(&bytes).unwrap();
    assert_eq!(op, back);
}

#[test]
fn for_each_numeric_dispatch_round_trips_the_variant() {
    // Raw numeric dispatch: the produced op bytes are the wire shape under
    // test, decoded back through the numeric BatchOp dispatcher.
    let bytes = wire_encode(&loop_op()).unwrap();
    let op: BatchOp = wire_decode(&bytes).unwrap();
    assert!(matches!(op, BatchOp::ForEach(_)));
}

#[test]
fn for_each_refuses_retired_named_wire_shape() {
    // A loop body must never re-enter the named channel: the numeric query
    // reference in `over` is refused on the named path.
    let request = mpack!({
        "over": {8_i64: {0_i64: 0_i64, 1_i64: [2_i64, {0_i64: 0_i64}]}},
        "bind_row": 0_i64,
        "for_each": { "id": 1_i64, "queries": {} }
    });
    let bytes = rmp_serde::to_vec_named(&request).unwrap();
    assert!(rmp_serde::from_slice::<BatchOp>(&bytes).is_err());
}

#[test]
fn for_each_is_write_reflects_body() {
    // Empty body → not a write.
    let read_only = BatchOp::ForEach(ForEachOp {
        over: FilterValue::Array(vec![]),
        bind_row: BindingSlot(0),
        batch: empty_inner_batch(),
    });
    assert!(!read_only.is_write());

    // A body containing an Insert → write, regardless of iteration count
    // (ADR Decision 5: classification is over the FULL static body, not
    // the runtime iteration count).
    let mut queries = TMap::default();
    queries.insert(
        OpSlot(1),
        crate::batch::QueryEntry {
            op: BatchOp::Insert(crate::write::InsertOp {
                insert_into: crate::TableRef::new("orders"),
                records_idmsgpack: Vec::new(),
                select: None,
                on_conflict: None,
            }),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    let mut inner = empty_inner_batch();
    inner.queries = queries;
    let write_body = BatchOp::ForEach(ForEachOp {
        // Zero iterations at runtime — still classified as a write.
        over: FilterValue::Array(vec![]),
        bind_row: BindingSlot(0),
        batch: inner,
    });
    assert!(write_body.is_write());
}

#[test]
fn for_each_table_ref_and_required_access_are_none() {
    let op = BatchOp::ForEach(ForEachOp {
        over: FilterValue::Array(vec![]),
        bind_row: BindingSlot(0),
        batch: empty_inner_batch(),
    });
    assert!(op.table_ref().is_none());
    assert!(op.required_access("test_db").is_none());
}
