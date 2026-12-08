//! Nested receipt round-trip over every `TransactionInfo` field and refusal
//! checks for a damaged receipt — driven through the public caller
//! `extract_receipts` with producer-shaped container input.
//!
//! `decode_nested_transaction` is `pub(crate)` and its module is private, so
//! this suite reaches it the same way production does: a request entry whose
//! op is a sub-batch and a response whose container `value` is a map of
//! alias -> serialized `QueryResult` shells (`query_runner.rs` shape).
//!
//! Watchdog caveat: decode calls here are synchronous; the elapsed checks of
//! other suites observe (but cannot preempt) them.

use shamir_collections::TMap;
use shamir_query_types::batch::{
    BatchOp, BatchRequest, BatchResponse, QueryEntry, ResultEncoding, SubBatchOp,
};
use shamir_types::types::value::QueryValue;

use crate::builder::batch::Batch;
use crate::builder::write::insert;
use crate::visibility::{TransactionInfo, VisibilityPendingReason, VisibilityState};
use crate::{extract_receipts, ClientError};

/// Producer wire DTO for one nested `TransactionInfo` (msgpack round-trip
/// through `QueryValue`, matching the server's `to_qv` encoding).
#[derive(serde::Serialize)]
struct WireReceipt {
    tx_id: u64,
    status: String,
    reason: Option<String>,
    abort_code: Option<String>,
    error: Option<String>,
    snapshot_version: Option<u64>,
    commit_version: Option<u64>,
    materialized: bool,
    visibility: Option<WireVisibility>,
}

#[derive(serde::Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum WireVisibility {
    Pending {
        visible_through: u64,
        blocking_version: u64,
        reason: VisibilityPendingReason,
    },
}

fn qv<T: serde::Serialize>(item: &T) -> QueryValue {
    let encoded = rmp_serde::to_vec_named(item).unwrap();
    rmp_serde::from_slice(&encoded).unwrap()
}

fn wire_receipt() -> WireReceipt {
    WireReceipt {
        tx_id: 9,
        status: "committed".to_owned(),
        reason: None,
        abort_code: Some("conflict".to_owned()),
        error: Some("row conflict".to_owned()),
        snapshot_version: Some(4),
        commit_version: Some(5),
        materialized: true,
        visibility: Some(WireVisibility::Pending {
            visible_through: 42,
            blocking_version: 43,
            reason: VisibilityPendingReason::Timeout,
        }),
    }
}

fn expected() -> TransactionInfo {
    TransactionInfo {
        tx_id: 9,
        status: "committed".to_owned(),
        reason: None,
        abort_code: Some("conflict".to_owned()),
        error: Some("row conflict".to_owned()),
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

/// Serialized `QueryResult` shell (row-less, receipt only) as
/// `query_runner.rs` stores it inside a container's `value` map.
fn nested_shell(receipt: &QueryValue) -> QueryValue {
    let mut inner = TMap::default();
    inner.insert("receipt".to_string(), receipt.clone());
    inner.insert("records".to_string(), QueryValue::List(Vec::new()));
    QueryValue::Map(inner)
}

fn sub_batch_request() -> BatchRequest {
    let mut inner = Batch::new();
    inner.insert("n", insert("items").row(QueryValue::Null));
    let mut queries = TMap::default();
    queries.insert(
        "outer".to_string(),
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
    BatchRequest {
        id: QueryValue::Null,
        name: None,
        transactional: false,
        isolation: None,
        visibility_wait: None,
        durability: None,
        index_visibility: None,
        queries,
        return_all: true,
        return_only: None,
        limits: Default::default(),
        result_encoding: ResultEncoding::Name,
        interner_epochs: TMap::default(),
    }
}

fn sub_batch_response(value: QueryValue) -> BatchResponse {
    let mut map = TMap::default();
    map.insert(
        "outer".to_string(),
        shamir_query_types::read::QueryResult {
            records: Vec::new(),
            value: Some(value),
            ..Default::default()
        },
    );
    BatchResponse {
        id: QueryValue::Null,
        results: map,
        execution_plan: Vec::new(),
        edge_provenance: TMap::default(),
        execution_time_us: 0,
        transaction: None,
        interner_delta: TMap::default(),
    }
}

#[test]
fn producer_control_decodes_every_field() {
    let mut value = TMap::default();
    value.insert("n".to_string(), nested_shell(&qv(&wire_receipt())));
    let receipts = extract_receipts(
        &sub_batch_request(),
        &sub_batch_response(QueryValue::Map(value)),
    )
    .unwrap();
    assert_eq!(receipts.len(), 1, "expected exactly one nested receipt");
    assert_eq!(receipts[0].alias, "outer.n");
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
    let mut damaged = match qv(&wire_receipt()) {
        QueryValue::Map(map) => map,
        other => panic!("producer DTO did not encode as map: {other:?}"),
    };
    damaged.swap_remove("tx_id");
    let mut value = TMap::default();
    value.insert("n".to_string(), nested_shell(&QueryValue::Map(damaged)));
    let result = extract_receipts(
        &sub_batch_request(),
        &sub_batch_response(QueryValue::Map(value)),
    );
    assert!(
        matches!(result, Err(ClientError::Protocol(_))),
        "damaged nested receipt must be a typed protocol refusal: {result:?}"
    );
}
