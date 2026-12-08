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

use shamir_query_types::read::QueryRecord;
use shamir_query_types::wire::DbResponse;
use shamir_types::types::value::QueryValue;

use crate::error::ClientError;
use crate::schema_migration::ApplicationMigrationSet;
use crate::tests::schema_migration::harness::{
    admin_batch_response, bound, client_on, head_value, in_flight_value, is_status, migration_set,
    read_request, respond, single_admin_op, target, with_in_flight, DB,
};

const ALIAS: &str = "application_schema_status";
const HEAD_ID: &str = "mig-a";
/// Arbitrary hostile-fixture checksum (the decode must accept any `Bin`).
const HOSTILE_CHECKSUM: [u8; 32] = [7; 32];

/// One-result direct-record batch response under `alias` (harness
/// producer convention).
fn batch_with(alias: &str, payload: QueryValue) -> DbResponse {
    DbResponse::Batch {
        response: admin_batch_response(alias, payload),
    }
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
    // The client call and the peer script run under ONE `tokio::join!`:
    // the request only reaches the wire while the client future is polled.
    let (result, ()) = tokio::join!(bound(client.status(DB, target(), set)), async {
        let Some((rid, request)) = bound(read_request(&mut server_reader)).await else {
            panic!("peer hit EOF before the status request arrived");
        };
        // The ACTUAL outbound op: one typed application_schema_status entry
        // under the documented alias (decoded, never guessed).
        let (alias, op) = single_admin_op(&request);
        assert_eq!(alias, ALIAS, "client must send the documented alias");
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
    batch_with(ALIAS, head_value(HEAD_ID, 1, checksum))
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
    let status = scripted_status(&set, batch_with(ALIAS, payload))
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
                message.starts_with(ALIAS),
                "case={case} refusal must carry the local alias, got: {message}"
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
        batch_with("wrong_alias", head_value(HEAD_ID, 1, HOSTILE_CHECKSUM)),
    )
    .await
    .expect_err("a missing alias must refuse");
    let message = expect_protocol_at_caller("missing_alias", err);
    assert_eq!(
        message,
        "application_schema_status result missing from batch response"
    );
}

#[tokio::test]
async fn empty_records_are_typed_refusal() {
    let set = single_migration_set();
    let mut reply = accepted_head_reply(&set);
    let DbResponse::Batch { response } = &mut reply else {
        panic!("fixture is a batch")
    };
    let result = response.results.get_mut(ALIAS).expect("seeded result");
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

#[tokio::test]
async fn non_direct_record_is_typed_refusal() {
    let set = single_migration_set();
    let mut reply = accepted_head_reply(&set);
    let DbResponse::Batch { response } = &mut reply else {
        panic!("fixture is a batch")
    };
    let result = response.results.get_mut(ALIAS).expect("seeded result");
    result.records[0] = QueryRecord::IdBytes(serde_bytes::ByteBuf::from(Vec::new()));
    let err = scripted_status(&set, reply)
        .await
        .expect_err("an id-keyed record must refuse");
    let message = expect_protocol_at_caller("non_direct", err);
    assert_eq!(
        message,
        "application_schema_status payload is not a direct record"
    );
}

#[tokio::test]
async fn non_map_direct_record_is_typed_refusal() {
    let set = single_migration_set();
    let err = scripted_status(&set, batch_with(ALIAS, QueryValue::Int(1)))
        .await
        .expect_err("a non-map record must refuse");
    let message = expect_protocol_at_caller("non_map", err);
    assert!(
        message.starts_with("application_schema_status payload decode:"),
        "the decode refusal carries the alias prefix: {message}"
    );
}

#[tokio::test]
async fn wrong_typed_shape_is_typed_refusal_and_repeatable() {
    // protocol_version is a required u16 field; a string smuggles a
    // shape this client must fail closed on.
    let set = single_migration_set();
    let mut map = shamir_collections::new_map();
    map.insert(
        String::from("protocol_version"),
        QueryValue::Str(String::from("v9")),
    );
    let reply = batch_with(ALIAS, QueryValue::Map(map));
    let first = scripted_status(&set, reply.clone())
        .await
        .expect_err("a wrong shape must refuse");
    let message = expect_protocol_at_caller("wrong_shape", first);
    let second = scripted_status(&set, reply)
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
    let status = scripted_status(&set, batch_with(ALIAS, stripped))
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
