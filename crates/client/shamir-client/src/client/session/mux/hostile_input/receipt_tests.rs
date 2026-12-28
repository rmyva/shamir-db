//! Nested receipt round-trip over every `TransactionInfo` field and refusal
//! checks for a damaged receipt — driven through the public caller
//! `extract_receipts` with producer-shaped container input.
//!
//! The nested walk is request-driven and fully typed: a request entry whose
//! op is a sub-batch descends into the container's `value` map of
//! `OpSlot -> QueryResult` shells, and each nested receipt is validated
//! exactly like the transactional path.
//!
//! Watchdog caveat: decode calls here are synchronous; the elapsed checks of
//! other suites observe (but cannot preempt) them.

use std::collections::BTreeMap;

use shamir_collections::TMap;
use shamir_query_builder::dict::{DictError, FieldResolver};
use shamir_query_types::batch::{
    BatchOp, BatchRequest, BatchResponse, QueryEntry, SubBatchOp, TransactionStatus,
};
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::FieldId;
use shamir_query_types::read::OpSlot;
use shamir_query_types::wire::{WireFault, WireFaultCode};
use shamir_query_types::write::DVal;

use crate::builder::batch::Batch;
use crate::builder::write::{doc, insert};
use crate::visibility::{TransactionInfo, VisibilityPendingReason, VisibilityState};
use crate::{extract_receipts, ClientError};

fn wire_receipt() -> TransactionInfo {
    TransactionInfo {
        tx_id: 9,
        status: TransactionStatus::Committed,
        reason: None,
        abort_code: Some(WireFaultCode::ConflictingBinding as u64),
        error: Some(WireFault::code(WireFaultCode::UniqueViolation)),
        snapshot_version: Some(4),
        commit_version: Some(5),
        materialized: true,
        visibility: Some(VisibilityState::Pending {
            visible_through: 42,
            blocking_version: 43,
            reason: VisibilityPendingReason::Timeout,
        }),
    }
}

fn expected() -> TransactionInfo {
    TransactionInfo {
        tx_id: 9,
        status: TransactionStatus::Committed,
        reason: None,
        abort_code: Some(WireFaultCode::ConflictingBinding as u64),
        error: Some(WireFault::code(WireFaultCode::UniqueViolation)),
        snapshot_version: Some(4),
        commit_version: Some(5),
        materialized: true,
        visibility: Some(VisibilityState::Pending {
            visible_through: 42,
            blocking_version: 43,
            reason: VisibilityPendingReason::Timeout,
        }),
    }
}

/// Typed `QueryResult` shell (row-less, receipt only) as the server stores
/// it inside a container's `value` map.
fn nested_shell(receipt: TransactionInfo) -> shamir_query_types::read::QueryResult {
    shamir_query_types::read::QueryResult::default().with_receipt(Some(receipt))
}

/// Always-resolving dictionary scope (FNV-1a of the spelling, mirroring the
/// query-builder test dictionary): the nested insert here is a structural
/// fixture, not a dictionary-semantics probe.
struct FixtureDict;

impl FieldResolver for FixtureDict {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in name.bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        FieldId::new(hash).ok_or(DictError::InvalidFieldId(hash))
    }
}

fn sub_batch_request() -> BatchRequest {
    let mut inner = Batch::new();
    inner
        .try_insert(
            "n",
            insert("items").row(doc().set_dval("f", DVal::Null)),
            &FixtureDict,
        )
        .expect("literal fixture insert lowers through the fixture dictionary");
    let mut queries = TMap::default();
    queries.insert(
        OpSlot(0),
        QueryEntry {
            op: BatchOp::Batch(SubBatchOp {
                batch: inner.build(),
                bind: TMap::default(),
            }),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    BatchRequest::default()
        .with_id(0)
        .with_name(None)
        .with_transactional(false)
        .with_isolation(None)
        .with_visibility_wait(None)
        .with_durability(None)
        .with_index_visibility(None)
        .with_queries(queries)
        .with_return_all(true)
        .with_return_only(None)
        .with_limits(Default::default())
        .with_interner_epochs(TMap::default())
        .with_scopes(Vec::new())
}

fn sub_batch_response(value: QueryResultValue) -> BatchResponse {
    let mut map = TMap::default();
    map.insert(
        OpSlot(0),
        shamir_query_types::read::QueryResult::default()
            .with_records(Vec::new())
            .set_value(Some(value)),
    );
    BatchResponse::default()
        .with_id(0)
        .with_results(map)
        .with_execution_plan(Vec::new())
        .with_edge_provenance(TMap::default())
        .with_execution_time_us(0)
        .with_transaction(None)
        .with_interner_delta(TMap::default())
}

fn nested_container(receipt: TransactionInfo) -> QueryResultValue {
    let mut entries = BTreeMap::new();
    entries.insert(OpSlot(0), nested_shell(receipt));
    QueryResultValue::SubBatch(entries)
}

#[test]
fn producer_control_decodes_every_field() {
    let receipts = extract_receipts(
        &sub_batch_request(),
        &sub_batch_response(nested_container(wire_receipt())),
    )
    .unwrap();
    assert_eq!(receipts.len(), 1, "expected exactly one nested receipt");
    assert_eq!(receipts[0].alias, "op0.op0");
    let decoded = &receipts[0].transaction;
    let expected = expected();
    assert_eq!(decoded.tx_id, expected.tx_id);
    assert_eq!(decoded.status, expected.status);
    assert_eq!(decoded.reason, expected.reason);
    assert_eq!(decoded.abort_code, expected.abort_code);
    assert_eq!(decoded.error, expected.error);
    assert_eq!(decoded.snapshot_version, expected.snapshot_version);
    assert_eq!(decoded.commit_version, expected.commit_version);
    assert_eq!(decoded.materialized, expected.materialized);
    assert_eq!(decoded.visibility, expected.visibility);
}

#[test]
fn damaged_nested_receipt_is_refused() {
    // blocking_version != visible_through + 1 fails TransactionInfo::validate
    // on the nested walk, exactly like the transactional path.
    let mut damaged = wire_receipt();
    damaged.visibility = Some(VisibilityState::Pending {
        visible_through: 5,
        blocking_version: 7,
        reason: VisibilityPendingReason::Timeout,
    });
    let result = extract_receipts(
        &sub_batch_request(),
        &sub_batch_response(nested_container(damaged)),
    );
    assert!(
        matches!(result, Err(ClientError::Protocol(_))),
        "damaged nested receipt must be a typed protocol refusal: {result:?}"
    );
}
