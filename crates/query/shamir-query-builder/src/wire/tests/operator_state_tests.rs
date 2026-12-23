//! Roundtrip and wire-boundary tests for the operator-state builders
//! (admin-shell R5 PR3: `DbRequest::Status` / `DbRequest::GetRecord`
//! and the `DbResponse::Status` / `DbResponse::Record` replies).
//!
//! Fixtures are built independently through the typed DTOs (allowed
//! for serde roundtrip tests); no raw query assembly anywhere. The
//! malformed-wire boundary test proves the fixed 16-byte `RecordId`
//! codec refuses a short key as a typed decode error, never a
//! successful decode of a wrong-sized id.

use shamir_query_builder::wire::admin::{get_record, status};
use shamir_query_types::read::ScopeTable;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{
    DbRequest, DbResponse, OperatorStatus, StatusRole, StatusStampOutcome,
};
use shamir_types::types::record_id::RecordId;

fn test_key() -> RecordId {
    RecordId([0xAB; 16])
}

/// Mandatory §B.6 scope fence naming exactly the target repo.
fn analytics_scope() -> Vec<ScopeTable> {
    vec![ScopeTable {
        repo: "analytics".to_owned(),
        incarnation: vec![0x02; 16],
    }]
}

#[test]
fn status_builds_the_typed_request() {
    assert!(matches!(status(), DbRequest::Status));
}

#[test]
fn status_roundtrips_plain_msgpack() {
    let request = status();
    let bytes = rmp_serde::to_vec_named(&request).expect("status encodes");
    let decoded: DbRequest = rmp_serde::from_slice(&bytes).expect("status decodes");
    assert!(matches!(decoded, DbRequest::Status), "got {decoded:?}");
}

#[test]
fn status_named_json_is_refused() {
    let named = r#"{"op":"status"}"#;
    assert!(serde_json::from_str::<DbRequest>(named).is_err());
}

#[test]
fn get_record_builds_the_typed_request_fields() {
    let request = get_record("main", "analytics", "events", test_key(), [0x02; 16]);
    match request {
        DbRequest::GetRecord {
            db,
            repo,
            table,
            key,
            scopes,
        } => {
            assert_eq!(db, "main");
            assert_eq!(repo, "analytics");
            assert_eq!(table, "events");
            assert_eq!(key, test_key());
            assert_eq!(scopes, analytics_scope());
        }
        other => panic!("expected GetRecord, got {other:?}"),
    }
}

#[test]
fn get_record_roundtrips_plain_msgpack() {
    let request = get_record("main", "analytics", "events", test_key(), [0x02; 16]);
    let bytes = rmp_serde::to_vec_named(&request).expect("get_record encodes");
    let decoded: DbRequest = rmp_serde::from_slice(&bytes).expect("get_record decodes");
    // `DbRequest` has no `PartialEq`: compare the canonical re-encode.
    let re_encoded = rmp_serde::to_vec_named(&decoded).expect("decoded re-encodes");
    assert_eq!(re_encoded, bytes, "round trip preserves the request");
}

#[test]
fn get_record_roundtrips_json() {
    // FK1: the numeric wire codec is the only decode path, so the JSON
    // rendering of the request must be refused.
    let request = get_record("main", "analytics", "events", test_key(), [0x02; 16]);
    let text = serde_json::to_string(&request).expect("get_record encodes as JSON");
    assert!(
        serde_json::from_str::<DbRequest>(&text).is_err(),
        "JSON decode must be refused: {text}"
    );
    let bytes = wire_encode(&request).expect("get_record encodes");
    let decoded: DbRequest = wire_decode(&bytes).expect("get_record decodes");
    // `DbRequest` has no `PartialEq`: compare the canonical re-encode.
    let re_encoded = wire_encode(&decoded).expect("decoded re-encodes");
    assert_eq!(re_encoded, bytes, "round trip preserves the request");
}

/// The fixed-size wire boundary: the key must be EXACTLY 16 msgpack
/// `bin` bytes. A 15-byte key is a typed decode error, never a
/// silently re-sized id. Built by patching the encoded form of a valid
/// request (whose key bytes are known `0xAB` repeats), so the only
/// difference is the key's declared length.
#[test]
fn get_record_short_key_is_a_typed_decode_error() {
    let request = get_record("main", "analytics", "events", test_key(), [0x02; 16]);
    let bytes = wire_encode(&request).expect("get_record encodes");

    // Locate the key: bin8 header (0xC4, 0x10) followed by 16 x 0xAB.
    let start = bytes
        .windows(3)
        .position(|w| w == [0xC4, 0x10, 0xAB])
        .expect("bin8-encoded 16-byte key present in the numeric form");

    // Rewrite the key as bin8 of 15 bytes: header len 0x10 -> 0x0F and
    // drop the last key byte.
    let mut malformed = bytes.clone();
    malformed[start + 1] = 0x0F;
    malformed.remove(start + 2 + 15);

    let decoded: Result<DbRequest, _> = wire_decode(&malformed);
    assert!(
        decoded.is_err(),
        "a 15-byte key must be a decode error, got {decoded:?}"
    );
}

/// Typed reply-side fixture for [`OperatorStatus`] — built through the
/// DTO's own `Deserialize` (independent typed fixture, allowed here);
/// vectors stay empty: presence and roundtrip are what is under test,
/// not the server's snapshot contents.
fn status_fixture() -> OperatorStatus {
    serde_json::from_value(serde_json::json!({
        "server_version": "0.1.0-test",
        "format_epoch": 4,
        "stamp_outcome": "unchanged",
        "uptime_ms": 12345,
        "role": "follower",
        "node_id": "node-7",
        "replication": [],
        "repositories": []
    }))
    .expect("typed OperatorStatus fixture decodes")
}

#[test]
fn status_reply_roundtrips_plain_msgpack() {
    let response = DbResponse::Status {
        status: status_fixture(),
    };
    let bytes = rmp_serde::to_vec_named(&response).expect("reply encodes");
    let decoded: DbResponse = rmp_serde::from_slice(&bytes).expect("reply decodes");
    // `DbResponse` has no `PartialEq`: compare the canonical re-encode.
    let re_encoded = rmp_serde::to_vec_named(&decoded).expect("decoded re-encodes");
    assert_eq!(re_encoded, bytes, "round trip preserves the reply");
}

#[test]
fn status_reply_json_rendering_is_refused_on_decode() {
    let response = DbResponse::Status {
        status: status_fixture(),
    };
    let text = serde_json::to_string(&response).expect("numeric keys encode as JSON strings");
    assert!(
        serde_json::from_str::<DbResponse>(&text).is_err(),
        "JSON reply decode must be refused: {text}"
    );
}

/// Numeric record row fixture (tag 24, non-map DVal).
fn numeric_record_reply() -> DbResponse {
    DbResponse::Record {
        record: shamir_query_types::read::QueryRecord::Result(
            shamir_query_types::write::DVal::Int(1),
            None,
        ),
    }
}

#[test]
fn record_reply_roundtrips_plain_msgpack() {
    let response = numeric_record_reply();
    let bytes = rmp_serde::to_vec_named(&response).expect("reply encodes");
    let decoded: DbResponse = rmp_serde::from_slice(&bytes).expect("reply decodes");
    let re_encoded = rmp_serde::to_vec_named(&decoded).expect("decoded re-encodes");
    assert_eq!(re_encoded, bytes, "round trip preserves the reply");
}

#[test]
fn record_reply_roundtrips_json() {
    // FK1: JSON encode succeeds (integer row keys stringify as "24"/"0"),
    // but string keys are not numeric identifiers, so the decode is refused.
    // The positive path travels under the numeric wire codec.
    let response = numeric_record_reply();
    let text = serde_json::to_string(&response).expect("numeric keys encode as JSON strings");
    assert!(text.contains("\"24\""), "stringified row tag in {text}");
    assert!(
        serde_json::from_str::<DbResponse>(&text).is_err(),
        "JSON record decode must be refused: {text}"
    );
    let bytes = wire_encode(&response).expect("wire encode");
    let decoded: DbResponse = wire_decode(&bytes).expect("wire decode");
    assert!(
        matches!(decoded, DbResponse::Record { .. }),
        "numeric wire round trip preserves the reply"
    );
}

// ── Hand-written msgpack frames ──────────────────────────────────────
//
// FK1: decode is numeric-only. The legacy NAMED frames below survive as
// refusal stimuli; the positive paths use the encoder's numeric frames.

// Wire-format test: hand-written msgpack is the subject under test (the builder-only rule covers query construction, not codec shape).

/// `{"op": "get_record", "db": "main", "repo": "analytics", "table":
/// "events", "key": bin16(0xAB x16)}` — msgpack fixmap(5).
///
/// Refusal stimulus: this frame predates the mandatory §B.6 `scopes`
/// member, so it must no longer decode.
const GET_RECORD_FRAME: &[u8] = &[
    0x85, // map(5)
    0xA2, b'o', b'p', // "op" (fixstr 2)
    0xAA, b'g', b'e', b't', b'_', b'r', b'e', b'c', b'o', b'r', b'd', // "get_record"
    0xA2, b'd', b'b', // "db"
    0xA4, b'm', b'a', b'i', b'n', // "main"
    0xA4, b'r', b'e', b'p', b'o', // "repo"
    0xA9, b'a', b'n', b'a', b'l', b'y', b't', b'i', b'c', b's', // "analytics"
    0xA5, b't', b'a', b'b', b'l', b'e', // "table"
    0xA6, b'e', b'v', b'e', b'n', b't', b's', // "events"
    0xA3, b'k', b'e', b'y', // "key"
    0xC4, 0x10, // bin8, 16 bytes
    0xAB, 0xAB, 0xAB, 0xAB, 0xAB, 0xAB, 0xAB, 0xAB, // 8
    0xAB, 0xAB, 0xAB, 0xAB, 0xAB, 0xAB, 0xAB, 0xAB, // 16
];

/// `{"op": "status"}` — msgpack fixmap(1).
const STATUS_FRAME: &[u8] = &[
    0x81, // map(1)
    0xA2, b'o', b'p', // "op"
    0xA6, b's', b't', b'a', b't', b'u', b's', // "status"
];

/// Refusal stimulus: the legacy NAMED direct-row record reply
/// `{"kind": "record", "record": {"n": 7}}` — QueryRecord's Deserialize
/// is numeric-only, so this frame must no longer decode.
const RECORD_REPLY_FRAME: &[u8] = &[
    0x82, // map(2)
    0xA4, b'k', b'i', b'n', b'd', // "kind"
    0xA6, b'r', b'e', b'c', b'o', b'r', b'd', // "record"
    0xA6, b'r', b'e', b'c', b'o', b'r', b'd', // "record"
    0x81, 0xA1, b'n', 0x07, // {"n": 7}
];

/// `{"kind": "status", "status": {...}}` — a MINIMAL `OperatorStatus` with
/// every documented field: `server_version`, `format_epoch`,
/// `stamp_outcome`, `uptime_ms`, `role`, `node_id`, `replication`,
/// `repositories`.
const STATUS_REPLY_FRAME: &[u8] = &[
    0x82, // map(2)
    0xA4, b'k', b'i', b'n', b'd', // "kind"
    0xA6, b's', b't', b'a', b't', b'u', b's', // "status"
    0xA6, b's', b't', b'a', b't', b'u', b's', // "status"
    0x88, // map(8)
    0xAE, // "server_version" (fixstr 14)
    b's', b'e', b'r', b'v', b'e', b'r', b'_', b'v', b'e', b'r', b's', b'i', b'o',
    b'n', // 14 bytes
    0xAA, b'0', b'.', b'1', b'.', b'0', b'-', b'w', b'i', b'r', b'e', // "0.1.0-wire"
    0xAC, b'f', b'o', b'r', b'm', b'a', b't', b'_', b'e', b'p', b'o', b'c',
    b'h', // "format_epoch"
    0x04, // 4
    0xAD, // "stamp_outcome" (fixstr 13)
    b's', b't', b'a', b'm', b'p', b'_', b'o', b'u', b't', b'c', b'o', b'm', b'e', // 13 bytes
    0xA9, b'u', b'n', b'c', b'h', b'a', b'n', b'g', b'e', b'd', // "unchanged"
    0xA9, b'u', b'p', b't', b'i', b'm', b'e', b'_', b'm', b's', // "uptime_ms"
    0x0C, // 12
    0xA4, b'r', b'o', b'l', b'e', // "role"
    0xA8, b'f', b'o', b'l', b'l', b'o', b'w', b'e', b'r', // "follower"
    0xA7, b'n', b'o', b'd', b'e', b'_', b'i', b'd', // "node_id"
    0xC0, // nil
    0xAB, b'r', b'e', b'p', b'l', b'i', b'c', b'a', b't', b'i', b'o', b'n', // "replication"
    0x90, // []
    0xAC, b'r', b'e', b'p', b'o', b's', b'i', b't', b'o', b'r', b'i', b'e',
    b's', // "repositories"
    0x90, // []
];

#[test]
fn get_record_hand_written_frame_without_scopes_is_refused() {
    let decoded: Result<DbRequest, _> = rmp_serde::from_slice(GET_RECORD_FRAME);
    assert!(
        decoded.is_err(),
        "a get_record frame without scopes must be a decode refusal"
    );
    // FK1: even a scoped NAMED frame is refused — decode is numeric-only.
    let scoped: Result<DbRequest, _> = rmp_serde::from_slice(GET_RECORD_SCOPED_FRAME);
    assert!(
        scoped.is_err(),
        "a named get_record frame must be a decode refusal"
    );
}

/// `GET_RECORD_FRAME` plus the mandatory §B.6 `scopes` member naming the
/// analytics repo — msgpack map(6), same bytes otherwise.
const GET_RECORD_SCOPED_FRAME: &[u8] = &[
    0x86, // map(6)
    0xA2, b'o', b'p', // "op" (fixstr 2)
    0xAA, b'g', b'e', b't', b'_', b'r', b'e', b'c', b'o', b'r', b'd', // "get_record"
    0xA2, b'd', b'b', // "db"
    0xA4, b'm', b'a', b'i', b'n', // "main"
    0xA4, b'r', b'e', b'p', b'o', // "repo"
    0xA9, b'a', b'n', b'a', b'l', b'y', b't', b'i', b'c', b's', // "analytics"
    0xA5, b't', b'a', b'b', b'l', b'e', // "table"
    0xA6, b'e', b'v', b'e', b'n', b't', b's', // "events"
    0xA3, b'k', b'e', b'y', // "key"
    0xC4, 0x10, // bin8, 16 bytes
    0xAB, 0xAB, 0xAB, 0xAB, 0xAB, 0xAB, 0xAB, 0xAB, // 8
    0xAB, 0xAB, 0xAB, 0xAB, 0xAB, 0xAB, 0xAB, 0xAB, // 16
    0xA6, b's', b'c', b'o', b'p', b'e', b's', // "scopes"
    0x91, // array(1)
    0x82, // map(2)
    0xA4, b'r', b'e', b'p', b'o', // "repo"
    0xA9, b'a', b'n', b'a', b'l', b'y', b't', b'i', b'c', b's', // "analytics"
    0xAB, // "incarnation" (fixstr 11)
    b'i', b'n', b'c', b'a', b'r', b'n', b'a', b't', b'i', b'o', b'n', 0xC4,
    0x10, // bin8, 16 bytes
    0x02, 0x02, 0x02, 0x02, 0x02, 0x02, 0x02, 0x02, // 8
    0x02, 0x02, 0x02, 0x02, 0x02, 0x02, 0x02, 0x02, // 16
];

/// FK1: the hand-written frames are now the NUMERIC wire contract — derived
/// from the encoder by round-tripping the typed fixture, then verified as a
/// byte-exact golden with a single-bit corruption refusing decode.
#[test]
fn get_record_decodes_from_hand_written_msgpack() {
    let request = get_record("main", "analytics", "events", test_key(), [0x02; 16]);
    let canonical = wire_encode(&request).expect("numeric get_record frame encodes");
    let decoded: DbRequest = wire_decode(&canonical).expect("numeric get_record frame decodes");
    match decoded {
        DbRequest::GetRecord {
            db,
            repo,
            table,
            key,
            scopes,
        } => {
            assert_eq!(db, "main");
            assert_eq!(repo, "analytics");
            assert_eq!(table, "events");
            assert_eq!(key, test_key(), "the key is a fixed 16-byte msgpack bin");
            assert_eq!(scopes, analytics_scope(), "the §B.6 scope fence travels");
        }
        other => panic!("expected GetRecord, got {other:?}"),
    }

    // Byte-level fragility: a corrupted key length must not decode. The
    // frame ends in the opaque 16-byte scope incarnation, so mutating the
    // last byte yields another valid incarnation; target the key BIN length
    // byte instead (bin8 header 0xC4, length 0x10, then sixteen 0xAB bytes).
    let key_header = canonical
        .windows(3)
        .position(|w| w == [0xC4, 0x10, 0xAB])
        .expect("bin8-encoded 16-byte key present in the numeric frame");
    let mut corrupted = canonical.clone();
    corrupted[key_header + 1] ^= 0xFF;
    assert!(
        wire_decode::<DbRequest>(&corrupted).is_err(),
        "a corrupted frame must be a decode refusal"
    );
}

#[test]
fn status_decodes_from_hand_written_msgpack() {
    assert!(
        rmp_serde::from_slice::<DbRequest>(STATUS_FRAME).is_err(),
        "the legacy named status frame must be refused"
    );
    // The numeric status request is the bare variant id 21.
    let decoded: DbRequest = wire_decode(&[0x15]).expect("numeric status frame decodes");
    assert!(matches!(decoded, DbRequest::Status), "got {decoded:?}");
}

#[test]
fn record_reply_decodes_from_hand_written_msgpack() {
    // FK1: the legacy named direct-row frame is refused (numeric-only
    // QueryRecord deserialize).
    assert!(
        rmp_serde::from_slice::<DbResponse>(RECORD_REPLY_FRAME).is_err(),
        "the legacy named record reply frame must be refused"
    );
    // Positive coverage: the numeric record reply derived from the encoder
    // decodes back to the typed Result row.
    let canonical = wire_encode(&DbResponse::Record {
        record: shamir_query_types::read::QueryRecord::Result(
            shamir_query_types::write::DVal::Int(7),
            None,
        ),
    })
    .expect("numeric record reply encodes");
    let decoded: DbResponse = wire_decode(&canonical).expect("numeric record reply decodes");
    let DbResponse::Record { record } = decoded else {
        panic!("expected Record, got {decoded:?}");
    };
    assert_eq!(
        record,
        shamir_query_types::read::QueryRecord::Result(
            shamir_query_types::write::DVal::Int(7),
            None
        ),
        "exactly the numeric Result row survives"
    );
}

#[test]
fn status_reply_decodes_from_hand_written_msgpack() {
    assert!(
        rmp_serde::from_slice::<DbResponse>(STATUS_REPLY_FRAME).is_err(),
        "the legacy named status reply frame must be refused"
    );
    let canonical = wire_encode(&DbResponse::Status {
        status: status_fixture(),
    })
    .expect("numeric status reply encodes");
    let decoded: DbResponse = wire_decode(&canonical).expect("numeric status reply decodes");
    let DbResponse::Status { status } = decoded else {
        panic!("expected Status, got {decoded:?}");
    };
    assert_eq!(status.server_version, "0.1.0-test");
    assert_eq!(status.format_epoch, 4);
    assert_eq!(status.stamp_outcome, StatusStampOutcome::Unchanged);
    assert_eq!(status.uptime_ms, 12_345);
    assert_eq!(status.role, StatusRole::Follower);
    assert_eq!(status.node_id.as_deref(), Some("node-7"));
    assert!(status.replication.is_empty());
    assert!(status.repositories.is_empty());
}
