//! Tests for `Batch::for_each` (Epic04/C, #654).

use shamir_query_types::batch::{BatchOp, ForEachOp};
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::{BindingSlot, FieldId, OpSlot};

use crate::batch::Batch;
use crate::dict::{DictError, FieldResolver};
use crate::query::Query;
use crate::val::{func, lit, param};

// ── dictionary scope ────────────────────────────────────────────────

/// Deterministic test dictionary (FNV-1a spelling → stable nonzero id).
#[derive(Debug, Clone, Copy, Default)]
struct TestDict;

fn fid(name: &str) -> FieldId {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    FieldId::new(hash).expect("FNV-1a hash must be nonzero")
}

impl FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        Ok(fid(name))
    }
}

fn scope() -> std::rc::Rc<dyn FieldResolver> {
    std::rc::Rc::new(TestDict)
}

// ============================================================================
// for_each_with_literal_array_over
// ============================================================================

#[test]
fn for_each_with_literal_array_over() {
    let mut inner = Batch::new();
    inner.try_query("item", Query::from("products")).unwrap();
    let inner_req = inner.build();

    let mut outer = Batch::new();
    outer.for_each("loop", vec![lit(1), lit(2)], 0, inner_req.clone());
    let req = outer.build();

    let entry = req.queries.get(&OpSlot(0)).expect("entry `loop` missing");
    match &entry.op {
        BatchOp::ForEach(fe) => {
            assert_eq!(
                fe.over,
                FilterValue::Array(vec![FilterValue::Int(1), FilterValue::Int(2)]),
                "over must be the literal array"
            );
            assert_eq!(fe.bind_row, BindingSlot(0), "bind_row must be preserved");
            assert_eq!(fe.batch, inner_req, "inner BatchRequest must round-trip");
        }
        other => panic!("expected BatchOp::ForEach, got {other:?}"),
    }
}

// ============================================================================
// for_each_with_query_ref_over
// ============================================================================

#[test]
fn for_each_with_query_ref_over() {
    let inner_req = Batch::new().build();

    let mut outer = Batch::new();
    let orders_handle = outer.try_query("orders", Query::from("orders")).unwrap();

    // over → $query ref into @orders[].id
    let over_ref = orders_handle
        .column(
            scope().as_ref(),
            [crate::val::NavStepInput::Key("id".to_string())],
        )
        .expect("field resolved");

    outer.for_each("loop", over_ref.clone(), 0, inner_req);
    let req = outer.build();

    // The `orders` read occupies slot 0; `for_each` is the next slot.
    let entry = req.queries.get(&OpSlot(1)).expect("entry `loop` missing");
    match &entry.op {
        BatchOp::ForEach(fe) => {
            assert_eq!(fe.over, over_ref, "over must be the $query-ref FilterValue");
            assert_eq!(fe.bind_row, BindingSlot(0));
        }
        other => panic!("expected BatchOp::ForEach, got {other:?}"),
    }
}

// ============================================================================
// for_each_with_fn_call_over
// ============================================================================

#[test]
fn for_each_with_fn_call_over() {
    let inner_req = Batch::new().build();

    let over_fn = func("RANGE", vec![lit(0), lit(10)]);

    let mut outer = Batch::new();
    outer.for_each("loop", over_fn.clone(), 0, inner_req);
    let req = outer.build();

    let entry = req.queries.get(&OpSlot(0)).expect("entry `loop` missing");
    match &entry.op {
        BatchOp::ForEach(fe) => {
            assert_eq!(fe.over, over_fn, "over must be the $fn-call FilterValue");
            assert!(matches!(fe.over, FilterValue::FnCall { .. }));
        }
        other => panic!("expected BatchOp::ForEach, got {other:?}"),
    }
}

// ============================================================================
// for_each_wire_roundtrip_is_for_each_not_batch
// ============================================================================

#[test]
fn for_each_wire_roundtrip_is_for_each_not_batch() {
    // Regression guard for the wire-key-collision bug fixed in #653:
    // ForEachOp's `batch` field is wire-renamed `for_each`, so a round-trip
    // through msgpack must decode as `BatchOp::ForEach`, never
    // `BatchOp::Batch`.
    let mut inner = Batch::new();
    inner.try_query("x", Query::from("t")).unwrap();
    let inner_req = inner.build();

    let mut outer = Batch::new();
    outer.for_each("loop", vec![lit(1)], 0, inner_req.clone());
    let req = outer.build();

    // FK1: FieldId only serializes under the numeric wire codec.
    let bytes = shamir_query_types::wire::codec::wire_encode(&req).expect("encode BatchRequest");
    let back: shamir_query_types::batch::BatchRequest =
        shamir_query_types::wire::codec::wire_decode(&bytes).expect("decode BatchRequest");

    let entry = back.queries.get(&OpSlot(0)).expect("entry `loop` missing");
    assert!(
        matches!(entry.op, BatchOp::ForEach(_)),
        "wire round-trip must decode as BatchOp::ForEach, got {:?}",
        entry.op
    );

    // Under the numeric wire codec the discriminator is the variant index:
    // decode slot 0's op and assert it is ForEach (never Batch), and that
    // the inner request survived intact.
    let back0 = back.queries.get(&OpSlot(0)).expect("slot 0 present");
    match &back0.op {
        BatchOp::ForEach(fe) => assert_eq!(fe.batch, inner_req, "inner request survives"),
        other => panic!("expected BatchOp::ForEach on the wire, got {other:?}"),
    }
}

// ============================================================================
// into_batch_op_for_for_each_op (escape hatch parity)
// ============================================================================

#[test]
fn for_each_builds_via_op_escape_hatch() {
    let fe = ForEachOp {
        over: FilterValue::Array(vec![]),
        bind_row: BindingSlot(0),
        batch: Batch::new().build(),
    };

    // ForEachOp does not implement IntoBatchOp directly (unlike SubBatchOp);
    // `Batch::for_each` is the intended, sole construction path. Verify the
    // op it builds matches manual construction.
    let manual = BatchOp::ForEach(fe.clone());

    let mut outer = Batch::new();
    outer.for_each("loop", fe.over, fe.bind_row.0, fe.batch);
    let req = outer.build();
    let entry = req.queries.get(&OpSlot(0)).unwrap();
    assert_eq!(entry.op, manual);

    let _ = param(0); // keep `param` import exercised for parity with sub_batch_tests style
}
