//! The typed reply slots (reply ids 5-7): a NUMERIC session reads the
//! migration replies as typed records at the record slot, keeps the
//! additive `in_flight.in_doubt_reason` evidence (present from the first
//! numeric form, decision O2), and refuses CLOSED a numeric reply that is
//! a generic direct record or carries a wrong typed reply id. These proofs
//! pin only the numeric slot behavior.

use std::future::Future;
use std::str::FromStr;

use shamir_query_types::admin::types::schema_migration::{
    SchemaMigrationErrorCode, SchemaMigrationInFlight, SchemaMigrationStatusResult,
};
use shamir_query_types::batch::BatchResponse;
use shamir_query_types::read::{OpSlot, QueryRecord, QueryResult, TypedReplyDto};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::write::DVal;
use shamir_types::types::record_id::RecordId;

use shamir_connect::common::envelope::ResponseEnvelope;

use crate::client::LifecycleHooks;

use super::harness::{migration_set, read_request, single_admin_op, DB};
use shamir_transport_tcp::framing::write_frame;

fn status_result(in_flight: Option<SchemaMigrationInFlight>) -> SchemaMigrationStatusResult {
    SchemaMigrationStatusResult {
        protocol_version: 1,
        target: shamir_query_types::admin::types::schema_migration::SchemaMigrationTarget {
            database_identity: RecordId::from_str("1111111111111111")
                .expect("sample identity is canonical"),
        },
        last_applied_id: None,
        last_applied_ordinal: 0,
        last_applied_checksum: None,
        checksum_validation: shamir_query_types::admin::types::schema_migration::SchemaMigrationChecksumValidation::NotChecked,
        in_flight,
        error: None,
        fence_generation: 0,
        applied: Vec::new(),
    }
}

/// Respond with the response encoded through the numeric wire codec: the
/// typed record emits the one-entry reply envelope at the record slot.
async fn respond_numeric<W: tokio::io::AsyncWriteExt + Unpin>(
    writer: &mut W,
    rid: Option<u32>,
    response: &shamir_query_types::wire::DbResponse,
) {
    let payload = wire_encode(response).expect("numeric DbResponse encodes");
    let envelope = ResponseEnvelope::ok(rid, payload);
    write_frame(writer, &envelope.to_msgpack().expect("encode envelope"))
        .await
        .expect("write response frame");
}

fn typed_status_batch(slot: OpSlot, record: QueryRecord) -> shamir_query_types::wire::DbResponse {
    let mut results = shamir_collections::new_map();
    results.insert(
        slot,
        QueryResult {
            records: vec![record],
            ..QueryResult::default()
        },
    );
    shamir_query_types::wire::DbResponse::Batch {
        response: BatchResponse {
            id: 0,
            results,
            execution_plan: Vec::new(),
            edge_provenance: shamir_collections::new_map(),
            execution_time_us: 0,
            transaction: None,
            interner_delta: shamir_collections::new_map(),
        },
    }
}

fn numeric_client(
    client_reader: impl tokio::io::AsyncRead + Unpin + Send + 'static,
    client_to_server: impl tokio::io::AsyncWrite + Unpin + Send + 'static,
) -> crate::Client {
    crate::Client::for_test(client_reader, client_to_server, LifecycleHooks::default())
}

async fn drain<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(std::time::Duration::from_secs(5), future)
        .await
        .expect("bounded future")
}

#[tokio::test]
async fn numeric_status_reads_the_typed_record_with_in_doubt_evidence() {
    let (client_to_server, server_reader) = tokio::io::duplex(64 * 1024);
    let (server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = numeric_client(client_reader, client_to_server);
    let peer = tokio::spawn(async move {
        let mut writer = server_writer;
        let mut reader = server_reader;
        let (rid, request) = drain(read_request(&mut reader))
            .await
            .expect("read numeric status request");
        let (slot, op) = single_admin_op(&request);
        assert!(matches!(
            op,
            shamir_query_types::admin::types::SchemaMigrationAdminOp::ApplicationSchemaStatus(_)
        ));
        let flight = SchemaMigrationInFlight {
            migration_id: String::from("m"),
            ordinal: 1,
            operation_index: Some(2),
            fence_generation: 7,
            status: String::from("in_doubt"),
            in_doubt_reason: Some(shamir_query_types::wire::WireFault::code(
                shamir_query_types::wire::WireFaultCode::DictionaryMismatch,
            )),
        };
        respond_numeric(
            &mut writer,
            rid,
            &typed_status_batch(
                slot,
                QueryRecord::TypedReply(Box::new(TypedReplyDto::SchemaMigrationStatusResult(
                    status_result(Some(flight)),
                ))),
            ),
        )
        .await;
    });
    let set = migration_set(&[]);
    let status = drain(client.status(DB, status_result(None).target, &set))
        .await
        .expect("typed status decodes");
    assert_eq!(status.last_applied_ordinal, 0);
    let flight = status.in_flight.expect("in-flight entry is kept");
    assert_eq!(
        flight.in_doubt_reason.as_deref(),
        Some(
            "dictionary_mismatch:the wire dictionary does not match the server's (dictionary_mismatch)"
        ),
        "the typed fault renders through the shared §15 prose renderer"
    );
    assert_eq!(flight.operation_index, Some(2));
    assert_eq!(flight.fence_generation, 7);
    drain(peer).await.expect("peer task");
}

#[tokio::test]
async fn numeric_status_refuses_a_generic_direct_record() {
    let (client_to_server, server_reader) = tokio::io::duplex(64 * 1024);
    let (server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = numeric_client(client_reader, client_to_server);
    let peer = tokio::spawn(async move {
        let mut writer = server_writer;
        let mut reader = server_reader;
        let (rid, request) = drain(read_request(&mut reader))
            .await
            .expect("read numeric status request");
        let (slot, _) = single_admin_op(&request);
        respond_numeric(
            &mut writer,
            rid,
            &typed_status_batch(
                slot,
                // A wire-legal NUMERIC row (tag 22) — structurally valid,
                // but not a typed reply record, so the consumer must
                // refuse it.
                QueryRecord::dml_output(DVal::Map(Default::default()), None)
                    .expect("empty dml row"),
            ),
        )
        .await;
    });
    let set = migration_set(&[]);
    let error = drain(client.status(DB, status_result(None).target, &set))
        .await
        .expect_err("a generic direct record is refused on a numeric request");
    assert!(
        error
            .to_string()
            .contains("numeric payload is not the expected typed reply record"),
        "{error}"
    );
    drain(peer).await.expect("peer task");
}

#[tokio::test]
async fn numeric_status_refuses_a_wrong_typed_reply_id() {
    let (client_to_server, server_reader) = tokio::io::duplex(64 * 1024);
    let (server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = numeric_client(client_reader, client_to_server);
    let peer = tokio::spawn(async move {
        let mut writer = server_writer;
        let mut reader = server_reader;
        let (rid, request) = drain(read_request(&mut reader))
            .await
            .expect("read numeric status request");
        let (slot, _) = single_admin_op(&request);
        // Reply id 5 (the apply result) at the STATUS slot: structurally
        // valid typed envelope, wrong family for this alias.
        let apply = TypedReplyDto::SchemaMigrationApplyResult(
            shamir_query_types::admin::types::schema_migration::SchemaMigrationApplyResult {
                protocol_version: 1,
                migration_id: String::from("m"),
                ordinal: 1,
                checksum: [0; 32],
                status: String::from("applied"),
                applied_at_unix_micros: None,
                fence_generation: None,
                error: Some(SchemaMigrationErrorCode::SchemaMigrationInDoubt),
            },
        );
        respond_numeric(
            &mut writer,
            rid,
            &typed_status_batch(slot, QueryRecord::TypedReply(Box::new(apply))),
        )
        .await;
    });
    let set = migration_set(&[]);
    let error = drain(client.status(DB, status_result(None).target, &set))
        .await
        .expect_err("a wrong typed reply id is refused at the status slot");
    assert!(
        error
            .to_string()
            .contains("numeric payload is not the expected typed reply record"),
        "{error}"
    );
    drain(peer).await.expect("peer task");
}

/// ADVERSARIAL (FK1 row 7): the server answers with a PERFECT typed status
/// record — but at the WRONG op slot (one past the slot the client's builder
/// assigned to the single-op batch), leaving the assigned slot empty. The
/// dial-level op-slot check is the fail-closed first line of defence (§A.7:
/// results are keyed by op slot; unknown/out-of-scope slots fail) and refuses
/// the reply by naming the out-of-scope slot; the record is never accepted
/// by position or by empty-response leniency.
#[tokio::test]
async fn numeric_status_refuses_a_result_at_a_wrong_op_slot() {
    let (client_to_server, server_reader) = tokio::io::duplex(64 * 1024);
    let (server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = numeric_client(client_reader, client_to_server);
    let peer = tokio::spawn(async move {
        let mut writer = server_writer;
        let mut reader = server_reader;
        let (rid, request) = drain(read_request(&mut reader))
            .await
            .expect("read numeric status request");
        let (slot, _) = single_admin_op(&request);
        let wrong_slot = OpSlot(slot.0 + 1);
        respond_numeric(
            &mut writer,
            rid,
            &typed_status_batch(
                wrong_slot,
                QueryRecord::TypedReply(Box::new(TypedReplyDto::SchemaMigrationStatusResult(
                    status_result(None),
                ))),
            ),
        )
        .await;
    });
    let set = migration_set(&[]);
    let error = drain(client.status(DB, status_result(None).target, &set))
        .await
        .expect_err("a result at the wrong op slot must be refused");
    match error {
        crate::MigrationError::Client(crate::error::ClientError::Protocol(message)) => {
            assert_eq!(
                message,
                "numeric dial: the reply results carry an unexpected operation slot 1 but the request has 1 operations"
            );
        }
        other => panic!("expected MigrationError::Client(Protocol), got {other}"),
    }
    drain(peer).await.expect("peer task");
}
