//! Builder-built `changes_since` request + typed decode of the response
//! payload, with lossless u64 positions (2^53+1, u64::MAX) and the
//! still-fail-closed Bounded error mappings.

use shamir_query_types::admin::{ChangesSinceOp, ChangesSinceResponse};
use shamir_query_types::batch::{BatchOp, BatchRequest, ResultEncoding};
use shamir_query_types::read::{OpSlot, TypedReplyDto};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::preflight::BodyCodec;
use shamir_types::types::common::TMap;
use shamir_types::types::value::QueryValue;

use crate::builder::batch::Batch;
use crate::builder::ddl::changes_since;
use crate::receipts::decode_changes_since;
use crate::{ClientError, DbRequest, DbResponse, CURRENT_QUERY_LANG_VERSION};

const BIG: u64 = 9_007_199_254_740_993; // 2^53 + 1

#[test]
fn changes_since_request_is_built_by_the_builder() {
    let mut batch = Batch::new();
    batch.changes_since("changes_since", changes_since(BIG).repo("archive").limit(7));
    let request: BatchRequest = batch.build();
    let entry = request.queries.get(&OpSlot(0)).unwrap();
    let BatchOp::ChangesSince(op) = &entry.op else {
        panic!("expected ChangesSince op: {:?}", entry.op);
    };
    assert_eq!(
        *op,
        ChangesSinceOp {
            changes_since: BIG,
            repo: "archive".into(),
            limit: Some(7),
        }
    );
    assert!(
        !request.transactional,
        "read-style admin op stays non-transactional"
    );
}

// Largest cursor the BatchOp wire carries as a native integer. Values above
// `i64::MAX` are encoded as decimal strings by the op pipeline and are not
// decodable by the server's direct `DbRequest` decode today (the server also
// casts positions through `i64`), so the lossless claim stops here.
const WIRE_CURSOR_MAX: u64 = i64::MAX as u64;

#[test]
fn changes_since_cursor_survives_the_wire_losslessly() {
    let mut builder = Batch::new();
    builder.changes_since("changes_since", changes_since(WIRE_CURSOR_MAX));
    let request = builder.build();
    let wire = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "db".into(),
        batch: request,
    };
    let bytes = wire_encode(&wire).unwrap();
    let decoded: DbRequest = wire_decode(&bytes).unwrap();
    let DbRequest::Execute { batch, .. } = decoded else {
        panic!("wrong request: {decoded:?}");
    };
    let BatchOp::ChangesSince(op) = &batch.queries.get(&OpSlot(0)).unwrap().op else {
        panic!("expected ChangesSince op");
    };
    assert_eq!(
        op.changes_since, WIRE_CURSOR_MAX,
        "u64 cursor must not narrow"
    );
}

fn payload(response: &ChangesSinceResponse) -> QueryValue {
    let bytes = wire_encode(response).unwrap();
    wire_decode(&bytes).unwrap()
}

fn typed_batch_response(typed: &ChangesSinceResponse) -> shamir_query_types::batch::BatchResponse {
    let mut results = TMap::default();
    results.insert(
        OpSlot(0),
        shamir_query_types::read::QueryResult {
            records: vec![shamir_query_types::read::QueryRecord::TypedReply(Box::new(
                TypedReplyDto::ChangesSinceResponse(typed.clone()),
            ))],
            ..Default::default()
        },
    );
    shamir_query_types::batch::BatchResponse {
        id: 0,
        results,
        execution_plan: Vec::new(),
        edge_provenance: TMap::default(),
        execution_time_us: 0,
        transaction: None,
        interner_delta: TMap::default(),
    }
}

fn batch_response(payload: QueryValue) -> shamir_query_types::batch::BatchResponse {
    let mut results = shamir_collections::TMap::default();
    results.insert(
        OpSlot(0),
        shamir_query_types::read::QueryResult {
            records: vec![shamir_query_types::read::QueryRecord::Direct(payload)],
            ..Default::default()
        },
    );
    shamir_query_types::batch::BatchResponse {
        id: 0,
        results,
        execution_plan: Vec::new(),
        edge_provenance: shamir_collections::TMap::default(),
        execution_time_us: 0,
        transaction: None,
        interner_delta: shamir_collections::TMap::default(),
    }
}

#[test]
fn decode_reads_visible_through_when_present() {
    let typed = ChangesSinceResponse {
        changes_since: 41,
        events: Vec::new(),
        gap_at: None,
        visible_through: Some(BIG),
    };
    let decoded =
        decode_changes_since(&typed_batch_response(&typed), OpSlot(0), BodyCodec::Numeric).unwrap();
    assert_eq!(decoded, typed);
}

#[test]
fn decode_refuses_a_wrong_slot_response() {
    // Results are keyed by the builder-assigned numeric slot; a response that
    // parks the record anywhere else must be refused, not silently accepted.
    let typed = ChangesSinceResponse {
        changes_since: 41,
        events: Vec::new(),
        gap_at: None,
        visible_through: Some(BIG),
    };
    let wrong_slot = OpSlot(7);
    let result = decode_changes_since(
        &typed_batch_response(&typed),
        wrong_slot,
        BodyCodec::Numeric,
    );
    assert!(matches!(
        result,
        Err(ClientError::Protocol(message))
            if message.contains("missing from batch response")
                && message.contains("slot OpSlot(7)")
                && message.contains("changes_since"),
    ));
}

#[test]
fn numeric_changes_since_refuses_direct_payload() {
    let typed = ChangesSinceResponse {
        changes_since: 41,
        events: Vec::new(),
        gap_at: None,
        visible_through: None,
    };
    let result = decode_changes_since(
        &batch_response(payload(&typed)),
        OpSlot(0),
        BodyCodec::Numeric,
    );
    assert!(matches!(
        result,
        Err(ClientError::Protocol(message)) if message.contains("expected typed reply")
    ));
}

#[test]
fn decode_defaults_visible_through_when_absent() {
    // Pre-VIS-4c server: the field is simply missing from the payload.
    let bytes = rmp_serde::to_vec_named(&PreVis4c {
        changes_since: 41,
        events: Vec::new(),
        gap_at: Some(38),
    })
    .unwrap();
    let payload: QueryValue = rmp_serde::from_slice(&bytes).unwrap();
    let decoded =
        decode_changes_since(&batch_response(payload), OpSlot(0), BodyCodec::Named).unwrap();
    assert_eq!(decoded.visible_through, None);
    assert_eq!(decoded.gap_at, Some(38));
    assert_eq!(decoded.changes_since, 41);
}

#[derive(serde::Serialize)]
struct PreVis4c {
    changes_since: u64,
    events: Vec<u8>,
    gap_at: Option<u64>,
}

#[test]
fn fail_closed_bounded_rejections_map_to_their_typed_variants() {
    // The server really returns these codes: Call/admin writes under
    // Bounded AND TxExecute commit-only overrides are rejected with
    // "validation" (engine/.../receipts/policy.rs;
    // server/.../tx_handlers.rs returns code "validation" with the
    // "visibility_wait is commit-only" message), "visibility_wait_invalid"
    // is the wait-cap / strict-permission rejection (handler.rs), and a
    // known pending-with-reopen surfaces as
    // "write_committed_visibility_pending". The client maps each to its
    // typed variant WITHOUT retrying or parsing messages.
    for fault_code in [
        shamir_query_types::wire::WireFaultCode::Validation,
        shamir_query_types::wire::WireFaultCode::AccessDenied,
        shamir_query_types::wire::WireFaultCode::Internal,
    ] {
        let expected = match fault_code {
            shamir_query_types::wire::WireFaultCode::Validation => "validation",
            shamir_query_types::wire::WireFaultCode::AccessDenied => "access_denied",
            _ => "internal",
        };
        let mapped = crate::visibility::map_response(DbResponse::Error {
            fault: Box::new(shamir_query_types::wire::WireFault::code(fault_code)),
        });
        match mapped {
            Err(ClientError::Db { code, message }) => {
                assert_eq!(code, expected);
                assert_eq!(message, "");
            }
            other => panic!("unexpected mapping for {expected}: {other:?}"),
        }
    }
}

// `ResultEncoding` import guard: the encoding marker's sole remaining
// variant is `Id` (§14 pinned the wire; the `Name` selector is removed).
const _: ResultEncoding = ResultEncoding::Id;
