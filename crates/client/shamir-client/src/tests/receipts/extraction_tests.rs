//! Per-alias receipt extraction from implicit (non-transactional) batch
//! responses. Wire fixtures are named-msgpack shapes the server emits
//! (`QueryResult.receipt`, row-less shells included).

use std::collections::BTreeMap;

use shamir_collections::TMap;
use shamir_query_types::batch::{
    BatchOp, BatchRequest, BatchResponse, ForEachOp, QueryEntry, TransactionInfo,
    TransactionStatus, VisibilityPendingReason, VisibilityState,
};
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::BindingSlot;
use shamir_query_types::read::OpSlot;

use shamir_query_types::write::DVal;

use crate::builder::batch::Batch;
use crate::builder::write::{doc, insert, Insert};
use crate::{extract_receipts, ClientError};

const BIG: u64 = 9_007_199_254_740_993; // 2^53 + 1

fn pending(visible_through: u64, reason: VisibilityPendingReason) -> VisibilityState {
    VisibilityState::Pending {
        visible_through,
        blocking_version: visible_through + 1,
        reason,
    }
}

/// Always-resolving dictionary scope (FNV-1a of the spelling, mirroring the
/// query-builder test dictionary): these inserts are structural fixtures,
/// not dictionary-semantics probes.
struct FixtureDict;

impl shamir_query_builder::dict::FieldResolver for FixtureDict {
    fn field(
        &self,
        name: &str,
    ) -> Result<shamir_query_types::read::FieldId, shamir_query_builder::dict::DictError> {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in name.bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        shamir_query_types::read::FieldId::new(hash)
            .ok_or(shamir_query_builder::dict::DictError::InvalidFieldId(hash))
    }
}

fn two_write_batch() -> BatchRequest {
    let mut batch = Batch::new();
    let scope = FixtureDict;
    batch
        .try_insert(
            "w1",
            insert("items").row(doc().set_dval("f", DVal::Null)),
            &scope,
        )
        .expect("literal fixture insert lowers through the fixture dictionary");
    batch
        .try_insert(
            "w2",
            Insert::with_repo("hot", "sessions").row(doc().set_dval("f", DVal::Null)),
            &scope,
        )
        .expect("literal fixture insert lowers through the fixture dictionary");
    batch.build()
}

fn response_with(
    results: impl IntoIterator<Item = (u64, Option<TransactionInfo>)>,
) -> BatchResponse {
    let mut map = TMap::default();
    for (slot, receipt) in results {
        map.insert(OpSlot(slot), QueryResultShell { receipt }.into_result());
    }
    BatchResponse::default()
        .with_id(0)
        .with_results(map)
        .with_execution_plan(Vec::new())
        .with_edge_provenance(TMap::default())
        .with_execution_time_us(0)
        .with_transaction(None)
        .with_interner_delta(TMap::default())
}

/// Row-less shell: suppressed aliases carry only their receipt.
struct QueryResultShell {
    receipt: Option<TransactionInfo>,
}

impl QueryResultShell {
    fn into_result(self) -> shamir_query_types::read::QueryResult {
        shamir_query_types::read::QueryResult::default().with_receipt(self.receipt)
    }
}

#[test]
fn visible_and_pending_aliases_yield_receipts_in_their_own_repos() {
    let request = two_write_batch();
    let response = response_with([
        (0, Some(TransactionInfo::committed(7, 40, 43, true))),
        (
            1,
            Some(
                TransactionInfo::committed(8, 40, 44, true)
                    .with_visibility(pending(42, VisibilityPendingReason::Timeout)),
            ),
        ),
    ]);
    let receipts = extract_receipts(&request, &response).unwrap();
    assert_eq!(receipts.len(), 2);
    let w1 = receipts.iter().find(|r| r.alias == "op0").unwrap();
    let w2 = receipts.iter().find(|r| r.alias == "op1").unwrap();
    assert_eq!(w1.visibility, VisibilityState::Visible);
    assert_eq!(w1.repo.as_deref(), Some("main"));
    assert_eq!(w1.transaction.commit_version, Some(43));
    assert_eq!(w2.visibility, pending(42, VisibilityPendingReason::Timeout));
    assert_eq!(w2.repo.as_deref(), Some("hot"));
    assert_eq!(w2.transaction.commit_version, Some(44));
}

#[test]
fn suppressed_write_alias_still_yields_its_receipt() {
    let mut request = two_write_batch();
    request.queries.get_mut(&OpSlot(1)).unwrap().return_result = false;
    // The server keeps a row-less shell carrying the receipt.
    let response = response_with([(
        1,
        Some(
            TransactionInfo::committed(8, 40, 44, true)
                .with_visibility(pending(43, VisibilityPendingReason::ReopenRequired)),
        ),
    )]);
    let receipts = extract_receipts(&request, &response).unwrap();
    assert_eq!(
        receipts.len(),
        1,
        "receipt must be read from the shell, not rows"
    );
    assert_eq!(receipts[0].alias, "op1");
    assert_eq!(
        receipts[0].visibility,
        pending(43, VisibilityPendingReason::ReopenRequired)
    );
}

#[test]
fn malformed_receipt_metadata_is_rejected_as_protocol() {
    let request = two_write_batch();
    // blocking_version != visible_through + 1 fails TransactionInfo::validate.
    let malformed =
        TransactionInfo::committed(9, 40, 44, true).with_visibility(VisibilityState::Pending {
            visible_through: 5,
            blocking_version: 7,
            reason: VisibilityPendingReason::Timeout,
        });
    let response = response_with([(0, Some(malformed))]);
    let result = extract_receipts(&request, &response);
    assert!(
        matches!(result, Err(ClientError::Protocol(_))),
        "{result:?}"
    );
}

#[test]
fn aborted_receipts_stay_typed_outcomes() {
    let request = two_write_batch();
    let response = response_with([(0, Some(aborted_info()))]);
    let result = extract_receipts(&request, &response);
    let Err(ClientError::TransactionOutcome(info)) = result else {
        panic!("expected typed outcome: {result:?}");
    };
    assert_eq!(info.status, TransactionStatus::Aborted);
}

/// Typed abort with a real classification fault.
fn aborted_info() -> TransactionInfo {
    TransactionInfo::aborted(
        9,
        shamir_query_types::wire::WireFault::code(
            shamir_query_types::wire::WireFaultCode::TxConflict,
        ),
    )
}

/// The typed nested result shape: a row-less `QueryResult` shell carrying
/// only its receipt, keyed by the inner request's op slot.
fn nested_shell(
    slot: u64,
    receipt: TransactionInfo,
) -> (OpSlot, shamir_query_types::read::QueryResult) {
    (
        OpSlot(slot),
        shamir_query_types::read::QueryResult::default().with_receipt(Some(receipt)),
    )
}

fn inner_batch_with(alias: &str) -> shamir_query_types::batch::BatchRequest {
    let mut batch = Batch::new();
    batch
        .try_insert(
            alias,
            insert("items").row(doc().set_dval("f", DVal::Null)),
            &FixtureDict,
        )
        .expect("literal fixture insert lowers through the fixture dictionary");
    batch.build()
}

fn request_with(queries: TMap<OpSlot, QueryEntry>) -> BatchRequest {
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

fn entry(op: BatchOp) -> QueryEntry {
    QueryEntry {
        op,
        return_result: true,
        after: Vec::new(),
        when: None,
        abort_on_skip: false,
    }
}

fn container_result(value: QueryResultValue) -> shamir_query_types::read::QueryResult {
    shamir_query_types::read::QueryResult::default()
        .with_records(Vec::new())
        .set_value(Some(value))
}

fn single_response(slot: OpSlot, result: shamir_query_types::read::QueryResult) -> BatchResponse {
    let mut map = TMap::default();
    map.insert(slot, result);
    BatchResponse::default()
        .with_id(0)
        .with_results(map)
        .with_execution_plan(Vec::new())
        .with_edge_provenance(TMap::default())
        .with_execution_time_us(0)
        .with_transaction(None)
        .with_interner_delta(TMap::default())
}

#[test]
fn sub_batch_nested_receipts_surface_with_path_aliases_and_no_repo() {
    // Real shape: the request entry is a BatchOp::Batch whose inner
    // request declares alias "inner"; the container has NO own receipt
    // and its `value` is a MAP of alias -> serialized QueryResult
    // (query_runner.rs:773-805). The container alias itself cannot derive
    // a repository.
    let mut queries = TMap::default();
    queries.insert(
        OpSlot(0),
        entry(BatchOp::Batch(shamir_query_types::batch::SubBatchOp {
            batch: inner_batch_with("inner"),
            bind: TMap::default(),
        })),
    );
    let request = request_with(queries);
    let mut value = BTreeMap::new();
    let (slot, shell) = nested_shell(0, TransactionInfo::committed(3, 1, 2, true));
    value.insert(slot, shell);
    let receipts = extract_receipts(
        &request,
        &single_response(
            OpSlot(0),
            container_result(QueryResultValue::SubBatch(value)),
        ),
    )
    .unwrap();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].alias, "op0.op0");
    assert_eq!(receipts[0].repo, None);
    assert_eq!(receipts[0].transaction.commit_version, Some(2));
}

#[test]
fn for_each_nested_receipts_surface_with_iteration_paths_and_no_repo() {
    // Real shape: the request entry is a BatchOp::ForEach whose inner
    // request declares alias "w"; the container's `value` is a LIST of
    // iteration maps of alias -> serialized QueryResult
    // (query_runner.rs:1065-1080).
    let mut queries = TMap::default();
    queries.insert(
        OpSlot(0),
        entry(BatchOp::ForEach(ForEachOp {
            over: FilterValue::Array(vec![FilterValue::Int(1), FilterValue::Int(2)]),
            bind_row: BindingSlot(0),
            batch: inner_batch_with("w"),
        })),
    );
    let request = request_with(queries);
    let iteration = |receipt: TransactionInfo| {
        let mut iter = BTreeMap::new();
        let (slot, shell) = nested_shell(0, receipt);
        iter.insert(slot, shell);
        iter
    };
    let receipts = extract_receipts(
        &request,
        &single_response(
            OpSlot(0),
            container_result(QueryResultValue::Loop(vec![
                iteration(TransactionInfo::committed(1, 0, 2, true)),
                iteration(TransactionInfo::committed(3, 0, 4, true).with_visibility(
                    VisibilityState::Pending {
                        visible_through: 3,
                        blocking_version: 4,
                        reason: VisibilityPendingReason::Timeout,
                    },
                )),
            ])),
        ),
    )
    .unwrap();
    let aliases: Vec<&str> = receipts.iter().map(|r| r.alias.as_str()).collect();
    assert_eq!(aliases, vec!["op0[0].op0", "op0[1].op0"]);
    assert!(receipts.iter().all(|r| r.repo.is_none()));
    assert_eq!(
        receipts[1].visibility,
        pending(3, VisibilityPendingReason::Timeout)
    );
}

#[test]
fn nested_positions_above_i64_max_decode_from_decimal_strings() {
    // The server turns nested u64 values above i64::MAX into
    // QueryValue::Big — a decimal string on the wire. The tolerant nested
    // decoder must accept them (u64::MAX and 2^53+1).
    let mut inner = Batch::new();
    let scope = FixtureDict;
    inner
        .try_insert(
            "max",
            insert("items").row(doc().set_dval("f", DVal::Null)),
            &scope,
        )
        .expect("literal fixture insert lowers through the fixture dictionary");
    inner
        .try_insert(
            "big",
            insert("items").row(doc().set_dval("f", DVal::Null)),
            &scope,
        )
        .expect("literal fixture insert lowers through the fixture dictionary");
    let mut queries = TMap::default();
    queries.insert(
        OpSlot(0),
        entry(BatchOp::Batch(shamir_query_types::batch::SubBatchOp {
            batch: inner.build(),
            bind: TMap::default(),
        })),
    );
    let request = request_with(queries);
    let mut value = BTreeMap::new();
    let (max_slot, max_shell) = nested_shell(
        0,
        TransactionInfo::committed(1, 0, u64::MAX, true)
            .with_visibility(pending(u64::MAX - 1, VisibilityPendingReason::Timeout)),
    );
    value.insert(max_slot, max_shell);
    let (big_slot, big_shell) = nested_shell(1, TransactionInfo::committed(2, 0, BIG, true));
    value.insert(big_slot, big_shell);
    let receipts = extract_receipts(
        &request,
        &single_response(
            OpSlot(0),
            container_result(QueryResultValue::SubBatch(value)),
        ),
    )
    .unwrap();
    assert_eq!(receipts.len(), 2);
    assert_eq!(receipts[0].alias, "op0.op0");
    assert_eq!(receipts[0].transaction.commit_version, Some(u64::MAX));
    assert_eq!(
        receipts[0].visibility,
        pending(u64::MAX - 1, VisibilityPendingReason::Timeout)
    );
    assert_eq!(receipts[1].alias, "op0.op1");
    assert_eq!(receipts[1].transaction.commit_version, Some(BIG));
}

#[test]
fn application_value_maps_are_never_treated_as_receipts() {
    // A read/call/write result's `value` is application data: even when
    // it happens to contain a map with a "receipt" key, extraction must
    // yield NOTHING (descent only happens under container request ops).
    // Non-container READ entry (a real query op through the builder).
    let mut batch = Batch::new();
    batch.query("w1", crate::builder::Query::from("items").unwrap_build());
    let request = batch.build();
    // Application data shaped like the old walker's target: an unresolved
    // value MAP whose MEMBER carries its own valid-looking receipt.
    // Non-container ops are never inspected, so this must fabricate NOTHING.
    let receipt_bytes =
        rmp_serde::to_vec_named(&TransactionInfo::committed(9, 0, 1, true)).unwrap();
    let phantom = rmpv::Value::Map(vec![(
        rmpv::Value::String("receipt".into()),
        rmp_serde::from_slice::<rmpv::Value>(&receipt_bytes).unwrap(),
    )]);
    let app_value = rmpv::Value::Map(vec![(rmpv::Value::String("phantom".into()), phantom)]);
    let mut map = TMap::default();
    map.insert(
        OpSlot(0),
        shamir_query_types::read::QueryResult::default()
            .with_records(Vec::new())
            .set_value(Some(QueryResultValue::Unresolved(app_value))),
    );
    let response = BatchResponse::default()
        .with_id(0)
        .with_results(map)
        .with_execution_plan(Vec::new())
        .with_edge_provenance(TMap::default())
        .with_execution_time_us(0)
        .with_transaction(None)
        .with_interner_delta(TMap::default());
    let receipts = extract_receipts(&request, &response).unwrap();
    assert!(
        receipts.is_empty(),
        "application data must not fabricate receipts: {receipts:?}"
    );
}
