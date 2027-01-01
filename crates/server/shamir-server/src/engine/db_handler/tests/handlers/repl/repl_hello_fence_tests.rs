use shamir_query_types::wire::codec::wire_encoded_len;
use shamir_query_types::wire::repl::ReplResponse;
use shamir_query_types::wire::{DbResponse, WireFaultCode};

use crate::db_handler::handlers::repl_handler::fence_required;
use shamir_query_types::ReplicationServe;

#[test]
fn empty_modes_do_not_require_fencing() {
    assert!(!fence_required(std::iter::empty()));
}

#[test]
fn durable_only_does_not_require_fencing() {
    assert!(!fence_required(
        [ReplicationServe::Durable, ReplicationServe::Durable].into_iter()
    ));
}

#[test]
fn any_completed_reseed_requires_fencing() {
    assert!(fence_required(
        [ReplicationServe::Durable, ReplicationServe::CompletedReseed].into_iter()
    ));
    assert!(fence_required(std::iter::once(
        ReplicationServe::CompletedReseed
    )));
}

#[test]
fn compact_result_too_large_refusal_fits_small_frame_room() {
    let refusal = DbResponse::Repl(ReplResponse::Error {
        leader_epoch: 1,
        fault_code: WireFaultCode::ResultTooLarge,
    });
    assert!(wire_encoded_len(&refusal).expect("refusal encodes") < 128);
}
