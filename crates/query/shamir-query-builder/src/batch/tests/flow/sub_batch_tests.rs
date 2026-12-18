//! Tests for `Batch::sub_batch`, `IntoBatchOp for SubBatchOp`, and `val::param`.

use std::rc::Rc;

use crate::batch::IntoBatchOp;
use shamir_collections::new_map;
use shamir_query_types::batch::{BatchOp, SubBatchOp};
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::{BindingSlot, FieldId, NavStep, OpSlot};

use crate::batch::Batch;
use crate::dict::{DictError, FieldResolver};
use crate::query::Query;
use crate::val::param;

// ── dictionary scope ────────────────────────────────────────────────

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

fn scope() -> Rc<dyn FieldResolver> {
    Rc::new(TestDict)
}

fn q(table: &str) -> Query {
    Query::from(table).with_scope(scope())
}

fn key(name: &str) -> crate::val::NavStepInput {
    crate::val::NavStepInput::Key(name.to_string())
}

// ============================================================================
// sub_batch_builds_batchop_batch
// ============================================================================

#[test]
fn sub_batch_builds_batchop_batch() {
    // Build a simple inner batch.
    let mut inner = Batch::new();
    inner.try_query("items", q("products")).unwrap();
    let inner_req = inner.build();

    // Bind slot 0 carries a literal.
    let mut bind = new_map();
    bind.insert(BindingSlot(0), FilterValue::Int(42));

    let mut outer = Batch::new();
    outer.sub_batch("proc", inner_req.clone(), bind.clone());
    let req = outer.build();

    let entry = req.queries.get(&OpSlot(0)).expect("entry `proc` missing");
    match &entry.op {
        BatchOp::Batch(sub) => {
            assert_eq!(sub.batch, inner_req, "inner BatchRequest must round-trip");
            assert_eq!(sub.bind, bind, "bind map must be preserved");
        }
        other => panic!("expected BatchOp::Batch, got {other:?}"),
    }
}

// ============================================================================
// sub_batch_bind_with_query_ref
// ============================================================================

#[test]
fn sub_batch_bind_with_query_ref() {
    // The outer batch has a query whose result is bound into the sub-batch.
    let mut inner = Batch::new();
    inner.try_query("data", q("orders")).unwrap();
    let inner_req = inner.build();

    let mut outer = Batch::new();
    let user_handle = outer.try_query("user", q("users")).unwrap();

    // bind slot 0 → numeric-slot $query ref into user[0].id
    let uid_ref = user_handle
        .first()
        .field(scope().as_ref(), [key("id")])
        .expect("field resolved");
    let mut bind = new_map();
    bind.insert(BindingSlot(0), uid_ref.clone());

    outer.sub_batch("proc", inner_req, bind);
    let req = outer.build();

    // "proc" is the second-declared entry → slot 1.
    let entry = req.queries.get(&OpSlot(1)).expect("entry `proc` missing");
    match &entry.op {
        BatchOp::Batch(sub) => {
            let got = sub.bind.get(&BindingSlot(0)).expect("bind slot 0 missing");
            assert_eq!(
                *got, uid_ref,
                "bind value must be the query-ref FilterValue"
            );
            let FilterValue::QueryRef { reference } = got else {
                panic!("expected QueryRef bind, got {got:?}");
            };
            assert_eq!(reference.op, OpSlot(user_handle.slot()));
            assert_eq!(
                reference.steps,
                vec![NavStep::Index(0), NavStep::Field(fid("id"))],
            );
        }
        other => panic!("expected BatchOp::Batch, got {other:?}"),
    }
}

// ============================================================================
// param_builds_param_value
// ============================================================================

#[test]
fn param_builds_param_value() {
    // Binding slots are request-local and zero-based (FK1: `SubBatchOp.bind`
    // is a slot-keyed map; the textual label stays client-side).
    let fv = param(0);
    assert_eq!(
        fv,
        FilterValue::Param {
            slot: BindingSlot(0)
        },
        "param() must produce FilterValue::Param with the binding slot"
    );

    // Round-trip through the numeric wire codec (FK1: binding slots are numeric).
    let bytes = shamir_query_types::wire::codec::wire_encode(&fv).expect("serialize");
    let back: FilterValue =
        shamir_query_types::wire::codec::wire_decode(&bytes).expect("round-trip");
    assert_eq!(back, fv, "Param must round-trip through the wire codec");
}

// ============================================================================
// sub_batch_handle_for_outer_ref
// ============================================================================

#[test]
fn sub_batch_handle_for_outer_ref() {
    let inner_req = Batch::new().build();

    let mut outer = Batch::new();
    let handle = outer.sub_batch("proc", inner_req, new_map());

    // The handle's alias must be "proc".
    assert_eq!(handle.alias(), "proc");
    assert_eq!(handle.slot(), 0);

    // handle.column("result") must produce a numeric-slot $query ref into
    // [<slot>].result — identical to the existing Handle behaviour.
    let col_ref = handle
        .column(scope().as_ref(), [key("result")])
        .expect("field resolved");
    let FilterValue::QueryRef { reference } = col_ref else {
        panic!("expected QueryRef");
    };
    assert_eq!(reference.op, OpSlot(handle.slot()));
    assert_eq!(
        reference.steps,
        vec![NavStep::All, NavStep::Field(fid("result"))],
    );

    // handle.first().field("id") must produce [<slot>][0].id.
    let row_ref = handle
        .first()
        .field(scope().as_ref(), [key("id")])
        .expect("field resolved");
    let FilterValue::QueryRef { reference } = row_ref else {
        panic!("expected QueryRef");
    };
    assert_eq!(reference.op, OpSlot(handle.slot()));
    assert_eq!(
        reference.steps,
        vec![NavStep::Index(0), NavStep::Field(fid("id"))],
    );
}

// ============================================================================
// into_batch_op_for_sub_batch_op
// ============================================================================

#[test]
fn into_batch_op_for_sub_batch_op() {
    let sub = SubBatchOp {
        batch: Batch::new().build(),
        bind: new_map(),
    };
    let op = sub.into_batch_op();
    assert!(
        matches!(op, BatchOp::Batch(_)),
        "SubBatchOp::into_batch_op must produce BatchOp::Batch"
    );
}
