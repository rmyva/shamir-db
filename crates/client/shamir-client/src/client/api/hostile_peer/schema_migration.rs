//! Hostile-peer tests for the PUBLIC status consumer path
//! ([`Client::status`] → `query_status_raw` → the typed receipt decode
//! and `compare_with_set`). The peer is a server-faithful producer: it
//! reads the REAL typed request, asserts the sent alias and the typed
//! `ApplicationSchemaStatus` op, and answers with typed [`DbResponse`]
//! fixtures built by the migration harness (`Bin` checksums, snake_case
//! codes, additive keys) — never hand-typed wire bytes. Oracles: the
//! accepted control decodes to exact typed values at the caller; every
//! hostile case (missing alias, empty records, non-direct record,
//! non-map record, wrong typed shape) is the typed `MigrationError`
//! with the documented message; a Pong reply refuses with
//! `expected Batch response`.

use shamir_query_types::admin::types::schema_migration::{
    SchemaMigrationChecksumValidation, SchemaMigrationStatusResult,
};
use shamir_query_types::batch::BatchResponse;
use shamir_query_types::read::{OpSlot, QueryRecord, TypedReplyDto};
use shamir_query_types::wire::DbResponse;

use crate::error::ClientError;
use crate::schema_migration::ApplicationMigrationSet;
use crate::tests::schema_migration::harness::{
    bound, client_on, head_value, in_flight_value, is_status, migration_set, read_request, respond,
    single_admin_op, target, typed_batch_response, with_in_flight, DB,
};

const ALIAS: &str = "application_schema_status";
const HEAD_ID: &str = "mig-a";
/// Arbitrary hostile-fixture checksum (the decode must accept any `Bin`).
const HOSTILE_CHECKSUM: [u8; 32] = [7; 32];

/// Build the numeric typed status reply that `client_on` negotiates.
fn typed_batch_with(slot: OpSlot, reply: TypedReplyDto) -> DbResponse {
    typed_batch_response(slot, reply)
}

/// Drives one full `Client::status` exchange against a scripted duplex
/// peer that answers with `peer_reply`; the peer asserts the REAL typed
/// request shape before replying.
async fn scripted_status(
    set: &ApplicationMigrationSet,
    peer_reply: DbResponse,
) -> Result<crate::MigrationStatus, crate::MigrationError> {
    let (to_server, mut server_reader) = tokio::io::duplex(64 * 1024);
    let (mut server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = client_on(client_reader, to_server);
    let (result, ()) = tokio::join!(bound(client.status(DB, target(), set)), async {
        let Some((rid, request)) = bound(read_request(&mut server_reader)).await else {
            panic!("peer hit EOF before the status request arrived");
        };
        let (slot, op) = single_admin_op(&request);
        assert_eq!(slot, OpSlot(0), "the single op is assigned slot 0");
        assert!(is_status(&op), "expected the typed status op, got {op:?}");
        respond(&mut server_writer, rid, peer_reply).await;
    });
    result
}

fn single_migration_set() -> ApplicationMigrationSet {
    migration_set(&[HEAD_ID])
}

fn accepted_head_reply(set: &ApplicationMigrationSet) -> DbResponse {
    // The head fixture carries the CANONICAL checksum of the local set's
    // single body — the value the server persists — so the caller-level
    // prefix verification can prove the prefix.
    let checksum = set.checksums()[0];
    typed_batch_with(OpSlot(0), head_value(HEAD_ID, 1, checksum))
}

/// A typed status reply whose protocol version is outside the supported
/// contract: valid closed numeric envelope, wrong shape at the caller.
fn status_with_protocol_version(version: u16) -> DbResponse {
    typed_batch_with(
        OpSlot(0),
        TypedReplyDto::SchemaMigrationStatusResult(SchemaMigrationStatusResult {
            protocol_version: version,
            target: target(),
            last_applied_id: None,
            last_applied_ordinal: 0,
            last_applied_checksum: None,
            checksum_validation: SchemaMigrationChecksumValidation::NotChecked,
            in_flight: None,
            error: None,
            fence_generation: 0,
            applied: Vec::new(),
        }),
    )
}

#[tokio::test]
async fn accepted_head_control_decodes_exactly_at_caller() {
    let set = single_migration_set();
    let status = scripted_status(&set, accepted_head_reply(&set))
        .await
        .expect("a server-faithful head must decode");
    assert_eq!(status.last_applied_id.as_deref(), Some(HEAD_ID));
    assert_eq!(status.last_applied_ordinal, 1);
    assert_eq!(status.last_applied_checksum, Some(set.checksums()[0]));
    assert_eq!(status.fence_generation, 2);
    assert_eq!(status.applied.len(), 1);
    assert_eq!(status.in_flight, None);
    assert_eq!(status.server_error, None);
    assert!(
        matches!(
            status.coverage,
            crate::PrefixCoverage::Verified { ordinal: 1 }
        ),
        "one verified applied entry must prove the prefix"
    );
    assert!(status.journal_checksum_verified());
    assert_eq!(status.next_local_ordinal, None, "set fully applied");
}

#[tokio::test]
async fn in_flight_reason_surfaces_at_the_caller() {
    let set = single_migration_set();
    let payload = with_in_flight(
        head_value(HEAD_ID, 1, HOSTILE_CHECKSUM),
        in_flight_value("mig-b", 2, Some(0), 2, "in_doubt", Some("fence_lost")),
    );
    let status = scripted_status(&set, typed_batch_with(OpSlot(0), payload))
        .await
        .expect("in-doubt status decodes");
    let flight = status.in_flight.expect("unresolved event must surface");
    // The typed wire carries no prose evidence: the in-doubt marker is the
    // typed INTERNAL fault, rendered through the shared §15 prose renderer
    // (the rendered `code:message` pair).
    assert_eq!(
        flight.in_doubt_reason.as_deref(),
        Some("internal:an internal server error occurred (internal)")
    );
    assert_eq!(flight.migration_id, "mig-b");
}

fn expect_protocol_at_caller(case: &str, err: crate::MigrationError) -> String {
    match err {
        crate::MigrationError::Client(ClientError::Protocol(message)) => {
            assert!(
                message.contains(ALIAS),
                "case={case} refusal must name the local alias, got: {message}"
            );
            message
        }
        other => panic!("case={case} expected MigrationError::Client(Protocol), got {other}"),
    }
}

#[tokio::test]
async fn missing_alias_is_typed_refusal_carrying_the_alias() {
    let set = single_migration_set();
    let err = scripted_status(
        &set,
        DbResponse::Batch {
            response: BatchResponse::default()
                .with_id(0)
                .with_results(shamir_collections::new_map())
                .with_execution_plan(Vec::new())
                .with_edge_provenance(shamir_collections::new_map())
                .with_execution_time_us(0)
                .with_transaction(None)
                .with_interner_delta(shamir_collections::new_map()),
        },
    )
    .await
    .expect_err("a batch with no results must refuse");
    let message = expect_protocol_at_caller("missing_alias", err);
    assert_eq!(
        message,
        "result for op slot 0 (application_schema_status) missing from batch response"
    );
}

#[tokio::test]
async fn empty_records_are_typed_refusal() {
    let set = single_migration_set();
    let mut reply = accepted_head_reply(&set);
    let DbResponse::Batch { response } = &mut reply else {
        panic!("fixture is a batch")
    };
    let result = response.results.get_mut(&OpSlot(0)).expect("seeded result");
    result.records.clear();
    let err = scripted_status(&set, reply)
        .await
        .expect_err("no records must refuse");
    let message = expect_protocol_at_caller("empty_records", err);
    assert_eq!(
        message,
        "application_schema_status result carries no payload record"
    );
}

fn expect_shape_mismatch(case: &str, err: crate::MigrationError) -> String {
    match err {
        crate::MigrationError::ShapeMismatch { message } => {
            assert_eq!(
                message, "status protocol_version 9 is not the supported 1",
                "case={case}"
            );
            message
        }
        other => panic!("case={case} expected MigrationError::ShapeMismatch, got {other}"),
    }
}

#[tokio::test]
async fn non_direct_record_is_typed_refusal() {
    // A numeric reply carries a wire-legal generic row (tag 24 scalar) at
    // the assigned slot instead of the typed status reply record: the
    // numeric consumer refuses it with the exact static refusal.
    let set = single_migration_set();
    let mut reply = accepted_head_reply(&set);
    let DbResponse::Batch { response } = &mut reply else {
        panic!("fixture is a batch")
    };
    response
        .results
        .get_mut(&OpSlot(0))
        .expect("seeded result")
        .records[0] = QueryRecord::Result(shamir_query_types::write::DVal::Int(1), None);
    let err = scripted_status(&set, reply)
        .await
        .expect_err("a generic numeric row record must refuse");
    match err {
        crate::MigrationError::Client(ClientError::Protocol(message)) => {
            assert_eq!(
                message,
                "status numeric payload is not the expected typed reply record"
            );
        }
        other => panic!("expected MigrationError::Client(Protocol), got {other}"),
    }
}

#[tokio::test]
async fn wrong_typed_shape_is_typed_refusal_and_repeatable() {
    // A closed typed status reply whose protocol_version is outside the
    // supported contract exercises the caller-level shape refusal; the
    // replay must refuse identically.
    let set = single_migration_set();
    let first = scripted_status(&set, status_with_protocol_version(9))
        .await
        .expect_err("a wrong shape must refuse");
    let message = expect_shape_mismatch("wrong_shape", first);
    let second = scripted_status(&set, status_with_protocol_version(9))
        .await
        .expect_err("a replay must refuse identically");
    let replay = expect_shape_mismatch("wrong_shape_replay", second);
    assert_eq!(message, replay, "the decode is deterministic");
}

#[tokio::test]
async fn dropped_checksum_entry_decodes_as_none_checksum_at_caller() {
    // A checksum is OPTIONAL on the wire: dropping the `Bin` field from
    // a single-entry head decodes with `last_applied_checksum == None`
    // (a changed decoded value, not a refusal).
    let set = single_migration_set();
    let mut stripped = head_value(HEAD_ID, 1, set.checksums()[0]);
    // Stripping the optional member is expressed on the TYPED DTO: an
    // absent `last_applied_checksum` is exactly the `None` decode.
    let TypedReplyDto::SchemaMigrationStatusResult(ref mut status) = stripped else {
        panic!("head fixture is a typed status reply")
    };
    status.last_applied_checksum = None;
    let status = scripted_status(&set, typed_batch_with(OpSlot(0), stripped))
        .await
        .expect("the checksum is optional");
    assert_eq!(status.last_applied_checksum, None);
}

/// A Pong reply cannot satisfy the batch consumer: the caller observes
/// the exact `expected Batch response` refusal.
#[tokio::test]
async fn pong_reply_does_not_satisfy_the_status_consumer() {
    let set = single_migration_set();
    let err = scripted_status(&set, DbResponse::Pong)
        .await
        .expect_err("a Pong must refuse the batch arm");
    match err {
        crate::MigrationError::Client(ClientError::Protocol(message)) => {
            assert_eq!(message, "expected Batch response");
        }
        other => panic!("expected MigrationError::Client(Protocol), got {other}"),
    }
}
