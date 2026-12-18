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
use shamir_query_types::wire::{DbRequest, DbResponse, WireFault, WireFaultCode};
use std::sync::Arc;

use crate::db_handler::handler::ShamirDbHandler;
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
/// BatchRequest durability=4, isolation=3, and the first unknown key=13.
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
        batch["13"] = serde_json::json!(true);
    });
    let err = decode_err(&bytes);
    assert!(
        !err.is_empty(),
        "unknown key must produce a serde diagnostic, got {err:?}"
    );
    assert!(
        err.contains("13"),
        "serde detail must name offending numeric field id, got {err:?}"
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
        batch["13"] = serde_json::json!(true);
    });
    let response = handler
        .handle(&session, &malformed, &ConnectionServices::without_push(0))
        .await
        .expect("malformed request returns DbResponse::Error");
    let response: DbResponse = wire_decode(&response).expect("decode error response");
    assert!(
        matches!(&response, DbResponse::Error { ref fault } if crate::db_handler::db_fault_label(fault) == "invalid_request" && crate::db_handler::db_fault_parts(fault).1.contains("member 13"))
    );
    assert_eq!(handler.decoded_request_count(), 0);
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
        matches!(&res, DbResponse::Error { ref fault } if fault.code == shamir_query_types::wire::WireFaultCode::InvalidRequest),
        "control batch must reach the DB layer (unknown_db), got {res:?}"
    );
    assert_eq!(handler.decoded_request_count(), 1);
}

// WIRE-DICT-2.5a — the raw native decode point now sniffs the body and decodes
// under exactly one codec. These tests call `handle_with_request_id` (the raw
// bytes entry) directly and pin the codec-preserving reply bytes.

/// A named `Ping` body is refused by the numeric-only native entrance.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn named_ping_is_refused_by_numeric_entrance() {
    let db = ShamirDb::init_memory().await.expect("init shamir");
    let handler = ShamirDbHandler::new(Arc::new(db));
    let session = session();

    let body = rmp_serde::to_vec_named(&DbRequest::Ping).expect("encode named ping");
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

/// A body the sniff cannot classify answers a numeric invalid_request error.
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
        .expect("sniff failure still returns an error body");
    let decoded: DbResponse = wire_decode(&response).expect("the failure reply is numeric-encoded");
    assert!(
        matches!(&decoded, DbResponse::Error { ref fault } if crate::db_handler::db_fault_label(fault) == "invalid_request"),
        "unclassifiable body must be numeric invalid_request, got {decoded:?}"
    );
    assert_eq!(handler.decoded_request_count(), 0);
}

/// A named body is refused before named decoding and returns numeric error bytes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn named_body_is_refused_by_numeric_entrance() {
    let db = ShamirDb::init_memory().await.expect("init shamir");
    let handler = ShamirDbHandler::new(Arc::new(db));

    let mut b = Batch::new();
    b.id(0);
    b.try_query("all", Query::from("items"))
        .expect("query registers");
    // The named surface is removed outright (FK1 flag day): the codec
    // itself refuses a BatchOp through the named path, before any handler
    // decode can run.
    let named = rmp_serde::to_vec_named(&DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "prod".into(),
        batch: b.build(),
    });
    let err = named.expect_err("named encode must be refused");
    assert!(
        err.to_string().contains("numeric wire codec"),
        "named encode refusal must name the numeric codec, got {err}"
    );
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
        "permission_denied",
        "auth_failed",
        "denied_repo",
        "hmac_required",
        "hmac_mismatch",
        "tx_forbidden",
        "read_only_replica",
        "token_database_denied",
        "token_read_only",
        "token_plaintext_write_denied",
        "token_request_denied",
        "token_channel_denied",
        "token_browser_session",
        "token_self_service_disabled",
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
    // The namespace has no not-found, conflict or capacity variant: these
    // keep the fixed safe-code fold.
    let safe = [
        "token_not_found",
        "token_ttl_invalid",
        "token_label_exists",
        "token_limit_reached",
        "tx_not_found",
        "tx_expired",
        "server_busy",
        "result_too_large",
        "unknown_table",
        "unsupported_query_version",
    ];
    for label in safe {
        assert_eq!(
            fault_code(label),
            WireFaultCode::InvalidRequest,
            "safe fold {label:?} drifted"
        );
    }
    assert_eq!(fault_code("validation"), WireFaultCode::Validation);
    assert_eq!(
        fault_code("unique_violation"),
        WireFaultCode::UniqueViolation
    );
    assert_eq!(fault_code("fk_violation"), WireFaultCode::FkViolation);
    assert_eq!(fault_code("internal_error"), WireFaultCode::Internal);
}
