//! `invalid_request` decode responses expose the typed DB error code and
//! preserve the serde diagnostic (including the malformed field/value).

use serde::de::{MapAccess, SeqAccess, Visitor};
use serde::ser::{SerializeMap, SerializeSeq};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::query::Query;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::preflight::raw_cursor::MAX_REQUEST_VALUES;
use shamir_query_types::wire::{DbRequest, DbResponse, WireFault, WireFaultCode};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::task::yield_now;

use crate::db_handler::handler::DecodeProbe;
use crate::db_handler::handler::ShamirDbHandler;
use crate::db_handler::native_handler::decode_request_gated;
use crate::db_handler::{db_fault_label, fault_code};
use crate::version::CURRENT_QUERY_LANG_VERSION;

fn session() -> Session {
    Session::new(
        [0xAB; 16],
        "alice".into(),
        SessionPermissions::new(false, false, vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        0,
    )
}

/// Serializes a JSON tree as MessagePack, writing decimal-string object keys
/// as integer map keys (the numeric field-id form of the wire).
struct NumericJson<'a>(&'a serde_json::Value);

impl Serialize for NumericJson<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            serde_json::Value::Null => serializer.serialize_unit(),
            serde_json::Value::Bool(value) => serializer.serialize_bool(*value),
            serde_json::Value::Number(value) => {
                if let Some(value) = value.as_i64() {
                    serializer.serialize_i64(value)
                } else if let Some(value) = value.as_u64() {
                    serializer.serialize_u64(value)
                } else {
                    serializer.serialize_f64(value.as_f64().expect("JSON number"))
                }
            }
            serde_json::Value::String(value) => serializer.serialize_str(value),
            serde_json::Value::Array(values) => {
                let mut output = serializer.serialize_seq(Some(values.len()))?;
                for value in values {
                    output.serialize_element(&NumericJson(value))?;
                }
                output.end()
            }
            serde_json::Value::Object(values) => {
                let mut output = serializer.serialize_map(Some(values.len()))?;
                for (key, value) in values {
                    match key.parse::<u64>() {
                        Ok(id) => output.serialize_entry(&id, &NumericJson(value))?,
                        Err(_) => output.serialize_entry(key, &NumericJson(value))?,
                    }
                }
                output.end()
            }
        }
    }
}

/// Decodes numeric MessagePack (integer map keys included) into a JSON tree;
/// integer keys become decimal strings, the inverse of [`NumericJson`].
struct JsonTree(serde_json::Value);

struct JsonKey(String);

impl<'de> Deserialize<'de> for JsonKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct KeyVisitor;
        impl Visitor<'_> for KeyVisitor {
            type Value = JsonKey;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an integer or string map key")
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<JsonKey, E> {
                Ok(JsonKey(v.to_string()))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<JsonKey, E> {
                Ok(JsonKey(v.to_string()))
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<JsonKey, E> {
                Ok(JsonKey(v.to_owned()))
            }
        }
        deserializer.deserialize_any(KeyVisitor)
    }
}

impl<'de> Deserialize<'de> for JsonTree {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct TreeVisitor;
        impl<'de> Visitor<'de> for TreeVisitor {
            type Value = JsonTree;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a MessagePack value")
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<JsonTree, E> {
                Ok(JsonTree(serde_json::Value::Null))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<JsonTree, E> {
                Ok(JsonTree(serde_json::Value::Null))
            }
            fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<JsonTree, E> {
                Ok(JsonTree(serde_json::Value::Bool(v)))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<JsonTree, E> {
                Ok(JsonTree(serde_json::Value::from(v)))
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<JsonTree, E> {
                Ok(JsonTree(serde_json::Value::from(v)))
            }
            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<JsonTree, E> {
                Ok(JsonTree(serde_json::Value::from(v)))
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<JsonTree, E> {
                Ok(JsonTree(serde_json::Value::String(v.to_owned())))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<JsonTree, A::Error> {
                let mut items = Vec::new();
                while let Some(JsonTree(item)) = seq.next_element()? {
                    items.push(item);
                }
                Ok(JsonTree(serde_json::Value::Array(items)))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<JsonTree, A::Error> {
                let mut object = serde_json::Map::new();
                while let Some((JsonKey(key), JsonTree(value))) = map.next_entry()? {
                    object.insert(key, value);
                }
                Ok(JsonTree(serde_json::Value::Object(object)))
            }
        }
        deserializer.deserialize_any(TreeVisitor)
    }
}

fn encode_numeric_value(value: &serde_json::Value, out: &mut Vec<u8>) {
    out.extend(rmp_serde::to_vec(&NumericJson(value)).expect("encode numeric value"));
}

/// Encode a valid numeric Execute request, round-trip its positional maps
/// through `serde_json::Value`, mutate the numeric BatchRequest fields, and
/// re-encode the numeric body. Numeric keys: DbRequest Execute=2, batch=2;
/// BatchRequest durability=4, isolation=3, and the first unknown key=14
/// (member 13 is the FK1 §B.6 scope table).
fn mutated_batch_bytes(mutate: impl FnOnce(&mut serde_json::Value)) -> Vec<u8> {
    let mut b = Batch::new();
    b.id(0);
    b.try_query("all", Query::from("items"))
        .expect("query registers");
    let req = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "prod".into(),
        batch: b.build(),
    };
    let mut v =
        rmp_serde::from_slice::<JsonTree>(&wire_encode(&req).expect("encode valid request"))
            .expect("valid numeric request round-trips to JSON value")
            .0;
    mutate(&mut v["2"]["2"]);
    let mut out = Vec::new();
    encode_numeric_value(&v, &mut out);
    out
}

fn decode_err(bytes: &[u8]) -> String {
    match wire_decode::<DbRequest>(bytes) {
        Err(e) => e.to_string(),
        Ok(_) => panic!("payload must be rejected at decode time"),
    }
}

#[test]
fn unknown_batch_key_fails_decode_and_names_the_field() {
    let bytes = mutated_batch_bytes(|batch| {
        batch["14"] = serde_json::json!(true);
    });
    let err = decode_err(&bytes);
    assert!(
        !err.is_empty(),
        "unknown key must produce a serde diagnostic, got {err:?}"
    );
    assert!(
        err.contains("14"),
        "serde detail must name offending numeric field id, got {err:?}"
    );
    assert!(
        err.contains("BatchRequest member 14 at [2, 2, 14]"),
        "serde detail must name type, member id and path, got {err:?}"
    );
}

#[test]
fn typo_durability_value_fails_decode_and_names_the_field() {
    let bytes = mutated_batch_bytes(|batch| {
        batch["4"] = serde_json::json!("syncedd");
    });
    let err = decode_err(&bytes);
    assert!(
        err.contains("durability"),
        "the refused field should be named: {err:?}"
    );
    assert!(
        err.contains("BatchRequest member 4 (durability) at [2, 2, 4]"),
        "the refusal must name type, member id and path: {err:?}"
    );
    assert!(
        !err.contains("syncedd"),
        "a refused identifier is never echoed: {err:?}"
    );
}

#[test]
fn typo_isolation_value_fails_decode_and_names_the_field() {
    let bytes = mutated_batch_bytes(|batch| {
        batch["3"] = serde_json::json!("snapshots");
    });
    let err = decode_err(&bytes);
    assert!(
        err.contains("isolation"),
        "the refused field should be named: {err:?}"
    );
    assert!(
        err.contains("BatchRequest member 3 (isolation) at [2, 2, 3]"),
        "the refusal must name type, member id and path: {err:?}"
    );
    assert!(
        !err.contains("snapshots"),
        "a refused identifier is never echoed: {err:?}"
    );
}

/// End-to-end through the handler: a malformed batch reaches the SAME
/// `invalid_request` decode gate (never a DB-layer response).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handler_rejects_unknown_batch_key_as_invalid_request() {
    let db = ShamirDb::init_memory().await.expect("init shamir");
    let handler = ShamirDbHandler::new(Arc::new(db));
    let session = session();

    let malformed = mutated_batch_bytes(|batch| {
        batch["14"] = serde_json::json!(true);
    });
    let response = handler
        .handle(&session, &malformed, &ConnectionServices::without_push(0))
        .await
        .expect("malformed request returns DbResponse::Error");
    let response: DbResponse = wire_decode(&response).expect("decode error response");
    assert!(
        matches!(&response, DbResponse::Error { ref fault } if crate::db_handler::db_fault_label(fault) == "invalid_request" && crate::db_handler::db_fault_parts(fault).1.contains("member 14"))
    );
    assert_eq!(handler.decoded_request_count(), 0);
}

/// API tokens were removed (session-only auth) and their numeric wire ids
/// 13-16 are now decode tombstones: raw frames with those root ids are
/// refused at decode with the `invalid_request` fault and never reach
/// dispatch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tombstoned_token_wire_ops_refused_at_decode() {
    for id in 13u8..=16 {
        let db = ShamirDb::init_memory().await.expect("init shamir");
        let handler = ShamirDbHandler::new(Arc::new(db));
        let bytes = [0x81, id, 0xc0];
        let response = handler
            .handle(&session(), &bytes, &ConnectionServices::without_push(0))
            .await
            .expect("refusal returns DbResponse::Error");
        let decoded: DbResponse = wire_decode(&response).expect("decode refusal");
        assert!(
            matches!(
                &decoded,
                DbResponse::Error { ref fault }
                    if db_fault_label(fault) == "invalid_request"
            ),
            "tombstoned token op id {id} must refuse as invalid_request, got {decoded:?}"
        );
        assert_eq!(handler.decoded_request_count(), 0);
    }
}

/// Control: the same envelope WITHOUT the mutation decodes fine and gets a
/// real DB-layer response (here: unknown_db, because `prod` was never
/// created) — proving the rejections above come from decode strictness,
/// not from the envelope being malformed overall.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn control_unmutated_batch_decodes_and_reaches_db_layer() {
    let bytes = mutated_batch_bytes(|_| {});
    assert!(wire_decode::<DbRequest>(&bytes).is_ok());

    let db = ShamirDb::init_memory().await.expect("init shamir");
    let handler = ShamirDbHandler::new(Arc::new(db));
    let res = handler
        .handle(&session(), &bytes, &ConnectionServices::without_push(0))
        .await
        .expect("valid envelope must decode");
    let res: DbResponse = wire_decode(&res).expect("decode response");
    assert!(
        matches!(&res, DbResponse::Error { ref fault } if fault.code == shamir_query_types::wire::WireFaultCode::UnknownDb),
        "control batch must reach the DB layer (unknown_db, code 38), got {res:?}"
    );
    assert_eq!(handler.decoded_request_count(), 1);
}

// The raw native decode point admits the numeric grammar only. These tests call
// `handle_with_request_id` (the raw bytes entry) directly and pin the reply bytes.

/// A named `Ping` body is refused by the numeric-only native entrance.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn named_ping_is_refused_by_numeric_entrance() {
    let db = ShamirDb::init_memory().await.expect("init shamir");
    let handler = ShamirDbHandler::new(Arc::new(db));
    let session = session();

    // {"op": "ping"}
    let body = [0x81, 0xa2, b'o', b'p', 0xa4, b'p', b'i', b'n', b'g'];
    let response = handler
        .handle_with_request_id(&session, &body, &ConnectionServices::without_push(0), None)
        .await
        .expect("named ping refusal returns numeric error");
    let decoded: DbResponse = wire_decode(&response).expect("refusal uses numeric wire");
    assert!(
        // The refusal prose is not carried on the wire (member 1 is
        // forbidden); the numeric-only classification is the diagnostic.
        matches!(&decoded, DbResponse::Error { ref fault } if crate::db_handler::db_fault_label(fault) == "invalid_request")
    );
    assert_eq!(handler.decoded_request_count(), 0);
}

/// (b) A NUMERIC `Ping` body (the single byte `00`, a bare unsigned root)
/// answers exactly the numeric `Pong` bytes, and `wire_decode` accepts them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn numeric_ping_replies_exact_numeric_pong_bytes() {
    let db = ShamirDb::init_memory().await.expect("init shamir");
    let handler = ShamirDbHandler::new(Arc::new(db));
    let session = session();

    // Hand-derived: 0x00 is positive-fixint 0, the bare numeric `Ping` id root.
    let body: &[u8] = &[0x00];
    let response = handler
        .handle_with_request_id(&session, body, &ConnectionServices::without_push(0), None)
        .await
        .expect("numeric ping succeeds");
    let expected = wire_encode(&DbResponse::Pong).expect("encode numeric pong");
    assert_eq!(
        response, expected,
        "numeric ping must reply byte-identical numeric pong"
    );
    let decoded: DbResponse =
        wire_decode(&response).expect("numeric reply decodes under wire_decode");
    assert!(
        matches!(decoded, DbResponse::Pong),
        "numeric reply must decode to Pong, got {decoded:?}"
    );
    assert_eq!(handler.decoded_request_count(), 1);
}

/// (c) A numeric root `{99: nil}` (unknown identifier) answers a NUMERIC
/// `invalid_request` error and the counter does NOT move.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn numeric_unknown_identifier_replies_numeric_invalid_request() {
    let db = ShamirDb::init_memory().await.expect("init shamir");
    let handler = ShamirDbHandler::new(Arc::new(db));
    let session = session();

    // Hand-derived: 0x81 fixmap(1), 0x63 positive-fixint 99 (the unknown id),
    // 0xc0 nil (the payload).
    let body: &[u8] = &[0x81, 0x63, 0xc0];
    let response = handler
        .handle_with_request_id(&session, body, &ConnectionServices::without_push(0), None)
        .await
        .expect("decode failure still returns an error body");
    let decoded: DbResponse = wire_decode(&response).expect("the failure reply is numeric-encoded");
    assert!(
        matches!(&decoded, DbResponse::Error { ref fault } if crate::db_handler::db_fault_label(fault) == "invalid_request"),
        "unknown numeric id must be invalid_request, got {decoded:?}"
    );
    assert_eq!(handler.decoded_request_count(), 0);
}

/// A body refused at its root answers a numeric invalid_request error.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unclassifiable_body_replies_numeric_invalid_request() {
    let db = ShamirDb::init_memory().await.expect("init shamir");
    let handler = ShamirDbHandler::new(Arc::new(db));
    let session = session();

    // Hand-derived: 0x80 is fixmap(0), an empty root map — no first key.
    let body: &[u8] = &[0x80];
    let response = handler
        .handle_with_request_id(&session, body, &ConnectionServices::without_push(0), None)
        .await
        .expect("root refusal still returns an error body");
    let decoded: DbResponse = wire_decode(&response).expect("the failure reply is numeric-encoded");
    assert!(
        matches!(&decoded, DbResponse::Error { ref fault } if crate::db_handler::db_fault_label(fault) == "invalid_request"),
        "unclassifiable body must be numeric invalid_request, got {decoded:?}"
    );
    assert_eq!(handler.decoded_request_count(), 0);
}

/// A named or mixed body is refused and answers the same reply bytes: the
/// numeric `invalid_request` fault and nothing else.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn named_body_is_refused_by_numeric_entrance() {
    let db = ShamirDb::init_memory().await.expect("init shamir");
    let handler = ShamirDbHandler::new(Arc::new(db));

    let session = session();

    // {"op": "execute", "db": "prod"}
    let named = [
        0x82, 0xa2, b'o', b'p', 0xa7, b'e', b'x', b'e', b'c', b'u', b't', b'e', 0xa2, b'd', b'b',
        0xa4, b'p', b'r', b'o', b'd',
    ];
    // Text first key followed by a numeric one.
    let mixed = [0x82, 0xa1, b'a', 0x01, 0x02, 0x03];
    let expected = wire_encode(&DbResponse::Error {
        fault: Box::new(WireFault::code(WireFaultCode::InvalidRequest)),
    })
    .expect("encode the refusal");
    for body in [&named[..], &mixed[..]] {
        let response = handler
            .handle_with_request_id(&session, body, &ConnectionServices::without_push(0), None)
            .await
            .expect("named body refusal returns numeric error");
        assert_eq!(response, expected, "{body:02x?}");
    }
    assert_eq!(handler.decoded_request_count(), 0);
}

/// Every code's primary label folds back to the same code (FK1 §15): the
/// `fault_code` table and the inverse `db_fault_label` table are consistent.
#[test]
fn fault_code_round_trips_every_primary_label() {
    let codes = [
        WireFaultCode::InvalidRequest,
        WireFaultCode::UnknownFieldId,
        WireFaultCode::DictionaryMismatch,
        WireFaultCode::AccessDenied,
        WireFaultCode::InternerQuotaExceeded,
        WireFaultCode::BadSlot,
        WireFaultCode::Validation,
        WireFaultCode::UniqueViolation,
        WireFaultCode::FkViolation,
        WireFaultCode::UnsupportedOperation,
        WireFaultCode::Internal,
        WireFaultCode::ConflictingBinding,
        WireFaultCode::MissingBinding,
        WireFaultCode::AmbiguousOutput,
    ];
    for code in codes {
        let label = db_fault_label(&WireFault::code(code));
        assert_eq!(fault_code(&label), code, "label {label:?} lost its code");
    }
}

/// Evidenced legacy classifications land on their intended codes.
#[test]
fn fault_code_maps_evidenced_labels_to_intended_codes() {
    let denials = [
        "access_denied",
        "auth_failed",
        "denied_repo",
        "tx_forbidden",
    ];
    for label in denials {
        assert_eq!(
            fault_code(label),
            WireFaultCode::AccessDenied,
            "authz denial {label:?} misclassified"
        );
    }
    assert_eq!(
        fault_code("not_supported"),
        WireFaultCode::UnsupportedOperation
    );
    assert_eq!(
        fault_code("online_export_not_configured"),
        WireFaultCode::UnsupportedOperation
    );
    let own = [
        ("tx_already_open", WireFaultCode::TxAlreadyOpen),
        ("tx_wrong_db", WireFaultCode::TxWrongDb),
        (
            "unsupported_query_version",
            WireFaultCode::UnsupportedQueryVersion,
        ),
    ];
    for (label, code) in own {
        assert_eq!(fault_code(label), code, "{label:?} misclassified");
    }
    // A label nobody classified (a function's own) keeps the safe-code fold.
    assert_eq!(
        fault_code("a_functions_own_label"),
        WireFaultCode::InvalidRequest
    );
    // `tx_expired` has its own code in the closed namespace (25), so it no
    // longer folds to the generic refusal.
    assert_eq!(fault_code("tx_expired"), WireFaultCode::TxExpired);
    assert_eq!(fault_code("validation"), WireFaultCode::Validation);
    assert_eq!(
        fault_code("unique_violation"),
        WireFaultCode::UniqueViolation
    );
    assert_eq!(fault_code("fk_violation"), WireFaultCode::FkViolation);
    assert_eq!(fault_code("internal_error"), WireFaultCode::Internal);
}

/// Every classified limit label without a dedicated code lands on
/// `Validation` — the shared caller-shape refusal is the contract, never a
/// silent `Internal`. Cursor pagination refusals keep their dedicated codes
/// 34..=36.
#[test]
fn fault_code_maps_limit_labels_to_validation() {
    let limits = [
        "pagination_too_large",
        "work_budget_exceeded",
        "too_many_iterations",
        "limits",
        "invalid_page_size",
    ];
    for label in limits {
        assert_eq!(
            fault_code(label),
            WireFaultCode::Validation,
            "limit refusal {label:?} misclassified"
        );
    }
    for (label, code) in [
        ("cursor_expired", WireFaultCode::CursorExpired),
        ("cursor_limit_exceeded", WireFaultCode::CursorLimitExceeded),
        ("cursor_page_too_large", WireFaultCode::CursorPageTooLarge),
    ] {
        assert_eq!(
            fault_code(label),
            code,
            "cursor refusal {label:?} misclassified"
        );
        assert_eq!(code.label(), label, "label round trip of {label:?}");
    }
}

/// The visibility / as-of / resync public labels keep their own numeric
/// codes (27..=33) instead of folding into `Validation` or `Internal`.
#[test]
fn fault_code_pins_the_visibility_labels_to_their_dedicated_codes() {
    let pairs = [
        ("as_of_future_version", WireFaultCode::AsOfFutureVersion),
        ("as_of_reopen_required", WireFaultCode::AsOfReopenRequired),
        (
            "visibility_future_version",
            WireFaultCode::VisibilityFutureVersion,
        ),
        (
            "visibility_wait_invalid",
            WireFaultCode::VisibilityWaitInvalid,
        ),
        (
            "write_committed_visibility_pending",
            WireFaultCode::WriteCommittedVisibilityPending,
        ),
        ("resync_required", WireFaultCode::ResyncRequired),
        (
            "as_of_visibility_timeout",
            WireFaultCode::AsOfVisibilityTimeout,
        ),
    ];
    for (label, expected) in pairs {
        assert_eq!(fault_code(label), expected, "label {label:?} misclassified");
        assert_eq!(expected.label(), label, "label round trip of {label:?}");
    }
}

/// Every classified not-supported label without a dedicated code lands on
/// `UnsupportedOperation`; `cursor_temporal_not_supported` keeps its dedicated
/// code 37.
#[test]
fn fault_code_maps_not_supported_labels() {
    for label in [
        "tx_cross_repo_not_supported",
        "cursor_with_version_not_supported",
    ] {
        assert_eq!(
            fault_code(label),
            WireFaultCode::UnsupportedOperation,
            "not-supported refusal {label:?} misclassified"
        );
    }
    assert_eq!(
        fault_code("cursor_temporal_not_supported"),
        WireFaultCode::CursorTemporalNotSupported
    );
    assert_eq!(
        WireFaultCode::CursorTemporalNotSupported.label(),
        "cursor_temporal_not_supported"
    );
}

/// Unclassified labels keep the SAFE refusal (`InvalidRequest`): a wrong
/// classification must never masquerade as a server `Internal` defect.
#[test]
fn fault_code_unclassified_labels_stay_invalid_request() {
    for label in ["query", "totally_unknown_future_code", ""] {
        assert_eq!(
            fault_code(label),
            WireFaultCode::InvalidRequest,
            "unclassified {label:?} drifted off the safe fold"
        );
    }
}

/// The wire response carries ONLY the numeric code (plus the decoder's
/// member hint when present); the prose stays local so the client renders
/// from structure, and the classification table picks the intended code.
#[test]
fn db_error_response_carries_numeric_code_and_member_hint() {
    use crate::db_handler::db_error_response;
    let DbResponse::Error { fault } = db_error_response("validation", "page too large") else {
        panic!("expected an Error response");
    };
    assert_eq!(fault.code, WireFaultCode::Validation);
    assert_eq!(fault.grammar_member, None);
    let DbResponse::Error { fault } =
        db_error_response("invalid_request", "refused: member 13 malformed")
    else {
        panic!("expected an Error response");
    };
    assert_eq!(fault.code, WireFaultCode::InvalidRequest);
    assert_eq!(fault.grammar_member, Some(13));
}

/// A newer language whose shape does not decode is refused by its version,
/// and the refusal names the supported range.
#[test]
fn a_newer_language_is_named_before_the_strict_decode() {
    use crate::db_handler::db_error_response;
    // `Execute` of language 6 with a member this build does not know.
    let body = [0x81, 0x02, 0x82, 0x00, 0x06, 0x09, 0x01];
    let Err(refused) = decode_request_gated(&body) else {
        panic!("the body must not decode");
    };
    assert_eq!(refused.label, "unsupported_query_version");
    let DbResponse::Error { fault } = db_error_response(refused.label, refused.message) else {
        panic!("expected an Error response");
    };
    assert_eq!(fault.code, WireFaultCode::UnsupportedQueryVersion);
    assert_eq!(
        (fault.grammar_member, fault.numeric_limit),
        (Some(5), Some(5))
    );
}

/// A small frame that decodes into millions of values is a limit refusal.
#[test]
fn a_request_with_too_many_values_is_a_limit_refusal() {
    use crate::db_handler::db_error_response;
    // `{Execute: [nil, ...]}`
    let count = MAX_REQUEST_VALUES as u32;
    let mut body = vec![0x81, 0x02, 0xdd];
    body.extend_from_slice(&count.to_be_bytes());
    body.resize(body.len() + count as usize, 0xc0);
    let Err(refused) = decode_request_gated(&body) else {
        panic!("the body must not decode");
    };
    assert_eq!(refused.label, "limits");
    let DbResponse::Error { fault } = db_error_response(refused.label, refused.message) else {
        panic!("expected an Error response");
    };
    assert_eq!(fault.code, WireFaultCode::Validation);
}

// --------------------------------------------------------------------------
// `off_worker_if_large` (handler/core.rs) — large bodies decode through the
// `block_in_place` offload branch.
// --------------------------------------------------------------------------

/// A syntactically valid `Execute` request whose encoded body exceeds
/// `OFF_WORKER_BODY_BYTES` (1 MiB), built from ADMITTED content: exactly
/// `BatchLimits::CEILING.max_queries` (1 000) plain `items` read query
/// slots — the admission cap itself — each carrying a ~2 KiB table name so
/// the encoded body clears the threshold deterministically (aliases are
/// client-side and never emitted, so the table names are the payload). The
/// fixture asserts its own admission by decoding cleanly; dispatch later
/// refuses it with `unknown_db` (`prod` does not exist), which is exactly
/// the decode-succeeded signal these tests assert on.
fn large_valid_request_bytes() -> Vec<u8> {
    // The admission cap itself: `BatchLimits::CEILING.max_queries`. The old
    // doubling fixture grew to 20 000+ slots, past this cap, and was refused
    // at decode — so the expected successful decode + `unknown_db` could
    // never be observed.
    const QUERY_SLOTS: u64 = 1_000;
    let mut b = Batch::new();
    b.id(0);
    for i in 0..QUERY_SLOTS {
        // A ~2 KiB table name per query: ~2 MiB of ADMITTED wire payload
        // (plain read queries; aliases are client-side and never emitted, so
        // the table names are the payload).
        b.try_query(
            format!("q{i}"),
            Query::from(format!("items{}", "t".repeat(2 * 1024))),
        )
        .expect("query registers");
    }
    let req = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "prod".into(),
        batch: b.build(),
    };
    let bytes = wire_encode(&req).expect("encode valid request");
    assert!(
        bytes.len() > 1024 * 1024,
        "fixture must exceed `OFF_WORKER_BODY_BYTES` (1 MiB), got {} bytes",
        bytes.len()
    );
    // The fixture asserts its own admission: it must decode cleanly before
    // any test relies on the decode-succeeded (`unknown_db`) signal.
    if let Err(refused) = decode_request_gated(&bytes) {
        panic!(
            "an admitted fixture must decode — refused: label={} message={}",
            refused.label, refused.message
        );
    }
    bytes
}

async fn assert_large_body_reached_db_layer(handler: &ShamirDbHandler, bytes: &[u8]) {
    let res = handler
        .handle(&session(), bytes, &ConnectionServices::without_push(0))
        .await
        .expect("large valid request must handle");
    let res: DbResponse = wire_decode(&res).expect("decode response");
    assert!(
        matches!(&res, DbResponse::Error { ref fault }
            if fault.code == WireFaultCode::UnknownDb),
        "a >1 MiB body must DECODE (reaching the db layer's unknown_db), got {res:?}"
    );
    assert_eq!(
        handler.decoded_request_count(),
        1,
        "the body must have passed through the decode entry (off_worker_if_large)"
    );
}

/// On a multi-thread runtime with a SINGLE worker thread, a >1 MiB body
/// decodes through the `block_in_place` branch (`off_worker_if_large`) and
/// the runtime keeps scheduling other tasks INSIDE that closure, before the
/// actual decode call. NARROW CLAIM: the handshake proves exactly that —
/// not that the decode moved to the dedicated blocking pool. `block_in_place`
/// keeps the task on its own converted worker; it never switches pools.
///
/// Determinism (no wall-clock, no tick threshold): the decode runs through
/// the per-handler `DecodeProbe` seam. The decode caller inside the closure
/// marks the offload branch and then WAITS on the probe's condvar until the
/// probe task has ticked at least once AFTER entering the closure and BEFORE
/// the decode runs; the probe releases it. The handshaked tick snapshot is
/// therefore >= 1 by construction whenever the runtime kept scheduling inside
/// the offload closure before the actual decode.
///
/// Red-reason: on synchronous decoding (the mutation this test must reject)
/// the offload branch is never entered, the witness stays unset, and the
/// test fails on `entered_offload` — it neither hangs nor depends on
/// machine speed.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn large_body_decode_schedules_inside_the_offload_closure() {
    let db = ShamirDb::init_memory().await.expect("init shamir");
    let probe = Arc::new(DecodeProbe::default());
    let handler = ShamirDbHandler::new(Arc::new(db)).with_decode_offload_probe(Arc::clone(&probe));
    let bytes = large_valid_request_bytes();

    let done = Arc::new(AtomicBool::new(false));

    // Probe FIRST, so it is parked on the worker before the handle task
    // monopolises (or, inside the offload closure, shares) it.
    let probe_task = {
        let probe = Arc::clone(&probe);
        let done = Arc::clone(&done);
        tokio::spawn(async move {
            while !done.load(Ordering::Acquire) {
                probe.tick();
                yield_now().await;
            }
        })
    };

    let result = tokio::spawn(async move {
        let conn = ConnectionServices::without_push(0);
        let res = handler.handle(&session(), &bytes, &conn).await;
        done.store(true, Ordering::Release);
        (handler, res)
    })
    .await
    .expect("handle task must not panic");
    probe_task.await.expect("probe task must not panic");

    let (handler, res) = result;
    let res = res.expect("large valid request must handle");
    let res: DbResponse = wire_decode(&res).expect("decode response");
    assert!(
        matches!(&res, DbResponse::Error { ref fault }
            if fault.code == WireFaultCode::UnknownDb),
        "a >1 MiB body must DECODE (reaching the db layer's unknown_db), got {res:?}"
    );
    assert_eq!(
        handler.decoded_request_count(),
        1,
        "the body must have passed through the decode entry (off_worker_if_large)"
    );
    assert!(
        probe.entered_offload(),
        "the >1 MiB body must decode through the offload branch (block_in_place), not the plain-decode branch"
    );
    assert!(
        probe.ticks_during_decode() >= 1,
        "the probe must tick inside the offload closure before the decode runs (handshaked snapshot), got {}",
        probe.ticks_during_decode()
    );
}

/// Control: on a `current_thread` runtime the same >1 MiB body still decodes
/// through the guard's plain-decode branch — a `block_in_place` there panics
/// ("can call blocking only on a multi-threaded runtime"), so this test pins
/// the `RuntimeFlavor::MultiThread` flavour guard in `off_worker_if_large`.
/// (The fixture is an admitted batch of 1 000 padded read queries sized to
/// clear the 1 MiB threshold.)
#[tokio::test]
async fn control_large_body_decodes_on_current_thread_runtime() {
    let db = ShamirDb::init_memory().await.expect("init shamir");
    let handler = ShamirDbHandler::new(Arc::new(db));
    let bytes = large_valid_request_bytes();
    assert_large_body_reached_db_layer(&handler, &bytes).await;
}
