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

use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_query_types::admin::types::schema_migration::SchemaMigrationStatusResult;
use shamir_query_types::batch::BatchResponse;
use shamir_query_types::read::{OpSlot, QueryRecord, QueryResult, TypedReplyDto};
use shamir_query_types::wire::preflight::BodyCodec;
use shamir_query_types::wire::DbResponse;
use shamir_transport_tcp::framing::write_frame;
use shamir_types::types::value::QueryValue;

use crate::client::{AuthKind, LifecycleHooks};
use crate::error::ClientError;
use crate::schema_migration::ApplicationMigrationSet;
use crate::tests::schema_migration::harness::{
    admin_batch_response, bound, head_value, in_flight_value, is_status, migration_set,
    read_request, respond, single_admin_op, target, with_in_flight, DB,
};

const ALIAS: &str = "application_schema_status";
const HEAD_ID: &str = "mig-a";
/// Arbitrary hostile-fixture checksum (the decode must accept any `Bin`).
const HOSTILE_CHECKSUM: [u8; 32] = [7; 32];

/// Build the numeric typed status reply that `client_on` negotiates.
/// Parsing the server-shaped payload through the DTO preserves the same
/// shape and values that the numeric reply slot carries on the wire.
fn typed_batch_with(slot: OpSlot, payload: QueryValue) -> DbResponse {
    let bytes = rmp_serde::to_vec_named(&payload).expect("encode status fixture");
    let status: SchemaMigrationStatusResult =
        rmp_serde::from_slice(&bytes).expect("decode status fixture DTO");
    let mut results = shamir_collections::new_map();
    results.insert(
        slot,
        QueryResult {
            records: vec![QueryRecord::TypedReply(Box::new(
                TypedReplyDto::SchemaMigrationStatusResult(status),
            ))],
            ..QueryResult::default()
        },
    );
    DbResponse::Batch {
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

/// Drives one full `Client::status` exchange against a scripted duplex
/// peer that answers with `peer_reply`; the peer asserts the REAL typed
/// request shape before replying.
async fn scripted_status(
    set: &ApplicationMigrationSet,
    peer_reply: DbResponse,
) -> Result<crate::MigrationStatus, crate::MigrationError> {
    scripted_status_with_codec(set, peer_reply, BodyCodec::Numeric).await
}

async fn scripted_status_with_codec(
    set: &ApplicationMigrationSet,
    peer_reply: DbResponse,
    codec: BodyCodec,
) -> Result<crate::MigrationStatus, crate::MigrationError> {
    let (to_server, mut server_reader) = tokio::io::duplex(64 * 1024);
    let (mut server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = crate::Client::for_test_with_auth_and_codec(
        client_reader,
        to_server,
        LifecycleHooks::default(),
        AuthKind::Scram,
        codec,
    );
    let (result, ()) = tokio::join!(bound(client.status(DB, target(), set)), async {
        let Some((rid, request)) = bound(read_request(&mut server_reader)).await else {
            panic!("peer hit EOF before the status request arrived");
        };
        let (slot, op) = single_admin_op(&request);
        assert_eq!(slot, OpSlot(0), "the single op is assigned slot 0");
        assert!(is_status(&op), "expected the typed status op, got {op:?}");
        match codec {
            BodyCodec::Numeric => respond(&mut server_writer, rid, peer_reply).await,
            BodyCodec::Named => {
                let payload =
                    rmp_serde::to_vec_named(&peer_reply).expect("named peer reply encodes");
                let envelope = ResponseEnvelope::ok(rid, payload);
                write_frame(
                    &mut server_writer,
                    &envelope.to_msgpack().expect("response envelope encodes"),
                )
                .await
                .expect("write named peer response");
            }
        }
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
    assert_eq!(flight.in_doubt_reason.as_deref(), Some("fence_lost"));
    assert_eq!(flight.migration_id, "mig-b");
}

fn expect_protocol_at_caller(case: &str, err: crate::MigrationError) -> String {
    match err {
        crate::MigrationError::Client(ClientError::Protocol(message)) => {
            assert!(
                message.starts_with("op slot 0 (") && message.contains(ALIAS),
                "case={case} refusal must name the op slot and local alias, got: {message}"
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
            response: BatchResponse {
                id: 0,
                results: shamir_collections::new_map(),
                execution_plan: Vec::new(),
                edge_provenance: shamir_collections::new_map(),
                execution_time_us: 0,
                transaction: None,
                interner_delta: shamir_collections::new_map(),
            },
        },
    )
    .await
    .expect_err("a batch with no results must refuse");
    let message = expect_protocol_at_caller("missing_alias", err);
    assert_eq!(
        message,
        "op slot for application_schema_status result missing from batch response"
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
        "op slot 0 (application_schema_status) result carries no payload record"
    );
}

#[tokio::test]
async fn non_direct_record_is_typed_refusal() {
    let set = single_migration_set();
    let mut reply = accepted_head_reply(&set);
    let DbResponse::Batch { response } = &mut reply else {
        panic!("fixture is a batch")
    };
    response
        .results
        .get_mut(&OpSlot(0))
        .expect("seeded result")
        .records[0] = QueryRecord::IdBytes(serde_bytes::ByteBuf::from(Vec::new()));
    let err = scripted_status_with_codec(&set, reply, BodyCodec::Named)
        .await
        .expect_err("an id-keyed record must refuse");
    let message = expect_protocol_at_caller("non_direct", err);
    assert_eq!(
        message,
        "op slot 0 (application_schema_status) payload is not a direct record"
    );
}

#[tokio::test]
async fn non_map_direct_record_is_typed_refusal() {
    let set = single_migration_set();
    let err = scripted_status_with_codec(
        &set,
        DbResponse::Batch {
            response: admin_batch_response(OpSlot(0), QueryValue::Int(1)),
        },
        BodyCodec::Named,
    )
    .await
    .expect_err("a non-map payload must refuse");
    let message = expect_protocol_at_caller("non_map", err);
    assert_eq!(
        message,
        "application_schema_status payload decode: invalid type: integer `1`, expected struct SchemaMigrationStatusResult"
    );
}

#[tokio::test]
async fn wrong_typed_shape_is_typed_refusal_and_repeatable() {
    // A status record with an invalid field type is encoded at numeric
    // typed reply ID 7 to exercise the DTO decode failure.
    let set = single_migration_set();
    let mut map = shamir_collections::new_map();
    map.insert(
        String::from("protocol_version"),
        QueryValue::Str(String::from("v9")),
    );
    let first = scripted_status_with_codec(
        &set,
        DbResponse::Batch {
            response: admin_batch_response(OpSlot(0), QueryValue::Map(map.clone())),
        },
        BodyCodec::Named,
    )
    .await
    .expect_err("a wrong shape must refuse");
    let message = expect_protocol_at_caller("wrong_shape", first);
    let second = scripted_status_with_codec(
        &set,
        DbResponse::Batch {
            response: admin_batch_response(OpSlot(0), QueryValue::Map(map)),
        },
        BodyCodec::Named,
    )
    .await
    .expect_err("a replay must refuse identically");
    let replay = expect_protocol_at_caller("wrong_shape_replay", second);
    assert_eq!(message, replay, "the decode is deterministic");
}

#[tokio::test]
async fn dropped_checksum_entry_decodes_as_none_checksum_at_caller() {
    // A checksum is OPTIONAL on the wire: dropping the `Bin` field from
    // a single-entry head decodes with `last_applied_checksum == None`
    // (a changed decoded value, not a refusal).
    let set = single_migration_set();
    let mut stripped = head_value(HEAD_ID, 1, set.checksums()[0]);
    let QueryValue::Map(ref mut map) = stripped else {
        panic!("fixture is a map")
    };
    map.shift_remove("last_applied_checksum");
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
