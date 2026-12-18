use std::rc::Rc;

use shamir_query_types::batch::{BatchOp, BatchPlanner};
use shamir_query_types::call::CallOp;
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::{FieldId, FieldTarget, OpSlot};

use crate::batch::{Batch, IntoBatchOp};
use crate::dict::{DictError, FieldResolver};
use crate::query::Query;
use crate::val::*;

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

fn key(name: &str) -> NavStepInput {
    NavStepInput::Key(name.to_string())
}

#[test]
fn constructors_and_batch_calls_have_identical_msgpack_bytes() {
    let default_values = [FilterValue::Int(7), FilterValue::String("x".into())];
    let expected = CallOp::new("f", default_values.clone());
    let mut batch = Batch::new();
    batch.call("f", "f", default_values.clone());
    let built = batch.build();
    let BatchOp::Call(actual) = built.queries[&OpSlot(0)].op.clone() else {
        panic!("expected call operation");
    };
    assert_eq!(actual, expected);
    assert_eq!(
        rmp_serde::to_vec_named(&actual).unwrap(),
        rmp_serde::to_vec_named(&expected).unwrap()
    );

    let explicit = CallOp::in_repo("f", "archive", default_values.clone());
    let mut batch = Batch::new();
    batch.call_in_repo("f", "f", "archive", default_values);
    let built = batch.build();
    let BatchOp::Call(actual) = built.queries[&OpSlot(0)].op.clone() else {
        panic!("expected repo-qualified call operation");
    };
    assert_eq!(actual, explicit);
    assert_eq!(
        rmp_serde::to_vec_named(&actual).unwrap(),
        rmp_serde::to_vec_named(&explicit).unwrap()
    );
}

// ============================================================================
// Batch::call — basic construction
// ============================================================================

#[test]
fn call_missing_reference_matches_planner() {
    let mut batch = Batch::new();
    batch.call(
        "call",
        "proc",
        // Out-of-range op slot: planner and try_build must both refuse it.
        [FilterValue::Array(vec![qref_all(9)])],
    );
    let request = batch.build();
    assert!(BatchPlanner::plan(&request.queries, &request.limits).is_err());
    assert!(batch.try_build().is_err());
}

#[test]
fn call_builds_call_op_with_params() {
    let mut b = Batch::new();
    b.call("p", "my_proc", [lit(1), lit("x")]);
    let req = b.build();

    let entry = &req.queries[&OpSlot(0)];
    assert!(entry.return_result);
    let BatchOp::Call(call) = &entry.op else {
        panic!("expected call operation");
    };
    assert_eq!(call.call, "my_proc");
    assert_eq!(call.params, vec![lit(1), lit("x")]);
}

#[test]
fn call_default_repo_is_main() {
    let mut b = Batch::new();
    b.call("p", "proc", Vec::<FilterValue>::new());
    let req = b.build();
    let BatchOp::Call(call) = &req.queries[&OpSlot(0)].op else {
        panic!("expected call operation");
    };
    assert_eq!(call.repo, "main");
}

// ============================================================================
// Batch::call_in_repo
// ============================================================================

#[test]
fn call_in_repo_sets_custom_repo() {
    let mut b = Batch::new();
    b.call_in_repo("p", "proc", "analytics", [lit(42)]);
    let req = b.build();
    let BatchOp::Call(call) = &req.queries[&OpSlot(0)].op else {
        panic!("expected call operation");
    };
    assert_eq!(call.repo, "analytics");
    assert_eq!(call.call, "proc");
}

// ============================================================================
// Wire snapshot via QueryValue
// ============================================================================

#[test]
fn call_wire_snapshot() {
    let mut b = Batch::new();
    b.call("p", "proc", [lit(1), lit("v")]);

    // Wire snapshot via the canonical numeric codec round-trip.
    let bytes = shamir_query_types::wire::codec::wire_encode(&b.build()).unwrap();
    let back: shamir_query_types::batch::BatchRequest =
        shamir_query_types::wire::codec::wire_decode(&bytes).expect("wire decode");
    let BatchOp::Call(call) = &back.queries[&OpSlot(0)].op else {
        panic!("expected call operation");
    };

    assert_eq!(call.call, "proc");
    assert_eq!(call.repo, "main");
    // Verify params survive the wire round-trip: [1, "v"].
    assert_eq!(call.params.len(), 2);
    assert_eq!(call.params[0], FilterValue::Int(1));
    assert_eq!(call.params[1], FilterValue::String("v".to_string()));
}

// ============================================================================
// msgpack round-trip
// ============================================================================

#[test]
fn call_round_trips_via_msgpack() {
    let mut b = Batch::new();
    b.call("p", "daily_report", [lit(2024), lit("Q1")]);

    let via_build = b.build();
    let via_msgpack = b.to_request_via_msgpack().unwrap();
    assert_eq!(via_build, via_msgpack);
}

// ============================================================================
// Handle from call is referenceable
// ============================================================================

#[test]
fn call_handle_produces_query_ref() {
    let mut b = Batch::new();
    let p = b.call("p", "get_ids", [lit(1)]);
    b.try_query(
        "q",
        q("t").where_eq(
            "id",
            p.first()
                .field(scope().as_ref(), [key("id")])
                .expect("field resolved"),
        ),
    )
    .unwrap();
    let req = b.build();

    let BatchOp::Read(rq) = &req.queries[&OpSlot(1)].op else {
        panic!("expected read operation");
    };
    let shamir_query_types::filter::Filter::Eq { field, value } =
        rq.r#where.as_ref().expect("where clause")
    else {
        panic!("expected Eq filter");
    };
    assert_eq!(
        field,
        &FieldTarget::Source(crate::dict::id_path(scope().as_ref(), "id").expect("path"))
    );
    let shamir_query_types::filter::FilterValue::QueryRef { reference } = value else {
        panic!("expected QueryRef value, got {value:?}");
    };
    // Numeric slot ref into the call op, with [0].id navigation.
    assert_eq!(reference.op, OpSlot(p.slot()));
    assert_eq!(
        reference.steps,
        vec![
            shamir_query_types::read::NavStep::Index(0),
            shamir_query_types::read::NavStep::Field(fid("id")),
        ],
    );
}

#[test]
fn call_handle_column_ref() {
    let mut b = Batch::new();
    let p = b.call("p", "proc", [lit(1)]);
    b.try_query(
        "q",
        q("t").where_in(
            "uid",
            [p.column(scope().as_ref(), [key("user_id")])
                .expect("field resolved")],
        ),
    )
    .unwrap();
    let req = b.build();

    let BatchOp::Read(rq) = &req.queries[&OpSlot(1)].op else {
        panic!("expected read operation");
    };
    let shamir_query_types::filter::Filter::In { field, values } =
        rq.r#where.as_ref().expect("where clause")
    else {
        panic!("expected In filter");
    };
    assert_eq!(
        field,
        &FieldTarget::Source(crate::dict::id_path(scope().as_ref(), "uid").expect("path"))
    );
    assert_eq!(values.len(), 1);
    let shamir_query_types::filter::FilterValue::QueryRef { reference } = &values[0] else {
        panic!("expected QueryRef value, got {:?}", values[0]);
    };
    // Numeric slot ref into the call op, with [].user_id navigation.
    assert_eq!(reference.op, OpSlot(p.slot()));
    assert_eq!(
        reference.steps,
        vec![
            shamir_query_types::read::NavStep::All,
            shamir_query_types::read::NavStep::Field(fid("user_id")),
        ],
    );
}

// ============================================================================
// IntoBatchOp for CallOp
// ============================================================================

#[test]
fn into_batch_op_call_op() {
    let op = CallOp {
        call: "fn".to_string(),
        params: vec![],
        repo: "main".to_string(),
    };
    let batch_op = op.into_batch_op();
    match batch_op {
        BatchOp::Call(_) => {}
        _ => panic!("expected Call"),
    }
}

// ============================================================================
// try_build validates call refs
// ============================================================================

#[test]
fn try_build_validates_call_ref_happy() {
    let mut b = Batch::new();
    let p = b.call("p", "proc", [lit(1)]);
    b.try_query(
        "q",
        q("t").where_eq(
            "x",
            p.first()
                .field(scope().as_ref(), [key("id")])
                .expect("field resolved"),
        ),
    )
    .unwrap();
    assert!(b.try_build().is_ok());
}

// ============================================================================
// call with no params
// ============================================================================

#[test]
fn call_no_params() {
    let mut b = Batch::new();
    b.call("p", "ping", Vec::<FilterValue>::new());
    let req = b.build();
    let BatchOp::Call(call) = &req.queries[&OpSlot(0)].op else {
        panic!("expected call operation");
    };
    assert_eq!(call.call, "ping");
    // params omitted or empty list
    assert!(
        call.params.is_empty(),
        "expected empty params, got {:?}",
        call.params
    );
}

// ============================================================================
// call via op() escape hatch with CallOp
// ============================================================================

#[test]
fn call_via_op_escape_hatch() {
    let mut b = Batch::new();
    let op = CallOp {
        call: "my_fn".to_string(),
        params: vec![lit(1)],
        repo: "main".to_string(),
    };
    b.op("c", op);
    let req = b.build();
    let BatchOp::Call(call) = &req.queries[&OpSlot(0)].op else {
        panic!("expected call operation");
    };
    assert_eq!(call.call, "my_fn");
}
