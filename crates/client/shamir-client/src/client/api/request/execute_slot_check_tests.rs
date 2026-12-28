//! Tests for the post-reply OpSlot validation of the batch execution
//! path: a reply whose results, execution_plan, or edge_provenance
//! reference operation slots beyond the request's op count must be
//! refused with the exact protocol error.

use shamir_collections::TMap;
use shamir_query_types::batch::{BatchResponse, EdgeKind};
use shamir_query_types::read::{OpSlot, QueryResult};

use crate::error::ClientError;

use super::execute_slot_check::check_batch_reply_slots;

fn refusal_message(response: &BatchResponse, op_count: usize) -> String {
    match check_batch_reply_slots(response, op_count) {
        Err(ClientError::Protocol(message)) => message,
        other => panic!("expected a protocol refusal, got {other:?}"),
    }
}

fn empty_reply() -> BatchResponse {
    BatchResponse::default()
        .with_id(1)
        .with_results(TMap::default())
        .with_execution_plan(Vec::new())
        .with_edge_provenance(TMap::default())
        .with_execution_time_us(0)
        .with_transaction(None)
        .with_interner_delta(TMap::default())
}

#[test]
fn results_key_above_op_count_is_refused() {
    let mut response = empty_reply();
    response.results.insert(OpSlot(3), QueryResult::default());
    assert_eq!(
        refusal_message(&response, 3),
        "numeric dial: the reply results carry an unexpected operation slot 3 but the request has 3 operations"
    );
}

#[test]
fn execution_plan_slot_above_op_count_is_refused() {
    let mut response = empty_reply();
    response.execution_plan = vec![vec![OpSlot(0)], vec![OpSlot(7)]];
    assert_eq!(
        refusal_message(&response, 3),
        "numeric dial: the reply execution_plan references operation slot 7 but the request has 3 operations"
    );
}

#[test]
fn edge_provenance_outer_key_above_op_count_is_refused() {
    let mut response = empty_reply();
    response.edge_provenance.insert(OpSlot(5), TMap::default());
    assert_eq!(
        refusal_message(&response, 3),
        "numeric dial: the reply edge_provenance key references operation slot 5 but the request has 3 operations"
    );
}

#[test]
fn edge_provenance_dependency_key_above_op_count_is_refused() {
    let mut response = empty_reply();
    let mut inner = TMap::default();
    inner.insert(OpSlot(7), EdgeKind::Explicit);
    response.edge_provenance.insert(OpSlot(0), inner);
    assert_eq!(
        refusal_message(&response, 3),
        "numeric dial: the reply edge_provenance dependency references operation slot 7 but the request has 3 operations"
    );
}

#[test]
fn an_in_range_reply_is_accepted() {
    let mut response = empty_reply();
    response.results.insert(OpSlot(0), QueryResult::default());
    response.execution_plan = vec![vec![OpSlot(0)]];
    let mut inner = TMap::default();
    inner.insert(OpSlot(1), EdgeKind::DataFlow);
    response.edge_provenance.insert(OpSlot(0), inner);
    assert!(check_batch_reply_slots(&response, 3).is_ok());
    assert!(check_batch_reply_slots(&empty_reply(), 3).is_ok());
}
