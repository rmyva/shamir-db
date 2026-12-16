//! Request-body raw-depth, exact-consumption and cap-layer boundary tests
//! for both wire codecs (task #365), extended with the shared gated reply
//! decoder (brief 433 / #2216).
//!
//! Every refusal control asserts the exact typed error variant — the
//! control proves a typed refusal, never a panic or a fallback decode.
//! Depth offsets: the named form is internally tagged, so the body root
//! map is level 1 and `BatchRequest` is level 2 (id lists start at 3);
//! the numeric form wraps the payload in an external-enum map, so id
//! lists start at level 4. The encoded body depth is measured for each fixture.

use shamir_query_types::wire::codec::{wire_encode, StrictIdsError};
use shamir_query_types::wire::preflight::numeric_caps::{AliasCollection, NumericPreflightError};
use shamir_query_types::wire::preflight::raw_cursor::{RawCursorError, MAX_RAW_WIRE_DEPTH};
use shamir_query_types::wire::preflight::{
    decode_db_request, decode_db_response, BodyCodec, ReplyDecodeError, RequestDecodeError,
};
use shamir_query_types::wire::{DbRequest, DbResponse};
use shamir_query_types::write::DVal;
use shamir_types::types::value::QueryValue;

/// Serialize a request-shaped raw MessagePack body with an intentionally
/// non-u64 list id. Both forms let raw preflight run before typed decoding.
fn raw_request_with_list_id(depth: usize, numeric: bool) -> Vec<u8> {
    let value = if numeric {
        numeric_raw_value(depth)
    } else {
        named_raw_value(depth)
    };
    let mut bytes = Vec::new();
    rmpv::encode::write_value(&mut bytes, &value).expect("raw request body");
    bytes
}

fn named_raw_value(depth: usize) -> rmpv::Value {
    use rmpv::Value;

    let id = (0..depth).fold(Value::Nil, |value, _| Value::Array(vec![value]));
    let map = |items: Vec<(Value, Value)>| Value::Map(items);
    let queries = map(vec![(Value::from("0"), map(Vec::new()))]);
    let batch = map(vec![
        (Value::from("id"), id),
        (Value::from("transactional"), Value::from(false)),
        (Value::from("queries"), queries),
    ]);
    map(vec![
        (Value::from("op"), Value::from("execute")),
        (Value::from("query_version"), Value::from(4)),
        (Value::from("db"), Value::from("main")),
        (Value::from("batch"), batch),
    ])
}

fn numeric_raw_value(depth: usize) -> rmpv::Value {
    use rmpv::Value;

    let id = (0..depth).fold(Value::Nil, |value, _| Value::Array(vec![value]));
    let map = |items: Vec<(Value, Value)>| Value::Map(items);
    let batch = map(vec![
        (Value::from(0), id),
        (Value::from(2), Value::from(false)),
        (Value::from(7), map(vec![(Value::from(0), map(Vec::new()))])),
        (Value::from(8), Value::from(true)),
    ]);
    let payload = map(vec![
        (Value::from(0), Value::from(4)),
        (Value::from(1), Value::from("main")),
        (Value::from(2), batch),
    ]);
    map(vec![(Value::from(2), payload)])
}

fn deep_record(depth: usize) -> DbResponse {
    let value = (0..depth).fold(DVal::Null, |value, _| DVal::Array(vec![value]));
    DbResponse::Record {
        // Tag 24 is the numeric row representation for a non-map result.
        record: shamir_query_types::read::QueryRecord::Result(value, None),
    }
}

fn named_deep_record(depth: usize) -> DbResponse {
    let value = (0..depth).fold(QueryValue::Null, |value, _| QueryValue::List(vec![value]));
    DbResponse::Record {
        record: shamir_query_types::read::QueryRecord::Direct(value),
    }
}

#[test]
fn both_request_codecs_reject_trailing_bytes_with_typed_refusal() {
    let mut named_trailing = rmp_serde::to_vec_named(&DbRequest::Ping).expect("named Ping");
    named_trailing.push(0xff);
    assert!(matches!(
        decode_db_request(&named_trailing),
        Err(RequestDecodeError::NamedDepth(RawCursorError::Malformed))
    ));

    let mut numeric_trailing = wire_encode(&DbRequest::Ping).expect("numeric Ping");
    numeric_trailing.push(0xff);
    assert!(matches!(
        decode_db_request(&numeric_trailing),
        Err(RequestDecodeError::NumericDepth(RawCursorError::Malformed))
    ));
}

/// Deepest container nesting of an encoded fixture, counted from the body
/// root (scalar = 0, root container = 1). Decodes via `rmpv`, so the
/// measurement is independent of the production depth walker under test.
fn measured_depth(bytes: &[u8]) -> usize {
    fn depth(value: &rmpv::Value) -> usize {
        match value {
            rmpv::Value::Array(items) => 1 + items.iter().map(depth).max().unwrap_or(0),
            rmpv::Value::Map(entries) => {
                1 + entries
                    .iter()
                    .map(|(key, val)| depth(key).max(depth(val)))
                    .max()
                    .unwrap_or(0)
            }
            _ => 0,
        }
    }
    let decoded =
        rmpv::decode::read_value(&mut &bytes[..]).expect("fixture must decode as msgpack");
    depth(&decoded)
}

#[test]
fn named_request_preflight_accepts_exact_depth_before_typed_id_refusal() {
    let cap = MAX_RAW_WIRE_DEPTH;
    let at_limit = raw_request_with_list_id(cap - 2, false);
    assert_eq!(
        measured_depth(&at_limit),
        cap,
        "named fixture must encode exactly {cap} containers"
    );
    assert!(decode_db_request(&at_limit).is_err());

    let over_limit = raw_request_with_list_id(cap - 1, false);
    assert_eq!(
        measured_depth(&over_limit),
        cap + 1,
        "named over-limit fixture must encode exactly {} containers",
        cap + 1
    );
    assert!(decode_db_request(&over_limit).is_err());
}

#[test]
fn numeric_request_preflight_accepts_exact_depth_before_typed_id_refusal() {
    let cap = MAX_RAW_WIRE_DEPTH;
    let at_limit = raw_request_with_list_id(cap - 3, true);
    assert_eq!(
        measured_depth(&at_limit),
        cap,
        "numeric fixture must encode exactly {cap} containers"
    );
    assert!(matches!(
        decode_db_request(&at_limit),
        // Exact depth passes raw preflight; numeric typed decoding then
        // rejects the intentionally malformed list-valued BatchRequest.id.
        Err(RequestDecodeError::NumericDecode(_))
    ));

    let over_limit = raw_request_with_list_id(cap - 2, true);
    assert_eq!(
        measured_depth(&over_limit),
        cap + 1,
        "numeric over-limit fixture must encode exactly {} containers",
        cap + 1
    );
    assert!(matches!(
        decode_db_request(&over_limit),
        Err(RequestDecodeError::NumericDepth(
            RawCursorError::DepthExceeded
        ))
    ));
}

#[test]
fn shared_reply_decoder_accepts_256_and_refuses_257_by_codec() {
    let named_at_limit = rmp_serde::to_vec_named(&named_deep_record(MAX_RAW_WIRE_DEPTH - 1))
        .expect("named depth 256");
    assert!(decode_db_response(&named_at_limit).is_err());
    let named_over =
        rmp_serde::to_vec_named(&named_deep_record(MAX_RAW_WIRE_DEPTH)).expect("named depth 257");
    assert!(matches!(
        decode_db_response(&named_over),
        Err(ReplyDecodeError::Raw(RawCursorError::DepthExceeded))
    ));

    let numeric_at_limit =
        wire_encode(&deep_record(MAX_RAW_WIRE_DEPTH - 4)).expect("numeric depth 256");
    let (numeric, codec) = decode_db_response(&numeric_at_limit).expect("numeric depth 256 reply");
    assert!(matches!(numeric, DbResponse::Record { .. }));
    assert_eq!(codec, BodyCodec::Numeric);
    let numeric_over = wire_encode(&deep_record(MAX_RAW_WIRE_DEPTH - 3)).expect("numeric 257");
    assert!(matches!(
        decode_db_response(&numeric_over),
        Err(ReplyDecodeError::Raw(RawCursorError::DepthExceeded))
    ));
}

#[test]
fn shared_reply_decoder_rejects_trailing_bytes_and_wrong_named_kind() {
    let mut named_trailing = rmp_serde::to_vec_named(&DbResponse::Pong).expect("named Pong");
    named_trailing.push(0xff);
    assert!(matches!(
        decode_db_response(&named_trailing),
        Err(ReplyDecodeError::Raw(RawCursorError::Malformed))
    ));

    let mut numeric_trailing = wire_encode(&DbResponse::Pong).expect("numeric Pong");
    numeric_trailing.push(0xff);
    assert!(matches!(
        decode_db_response(&numeric_trailing),
        Err(ReplyDecodeError::Raw(RawCursorError::Malformed))
    ));

    assert!(matches!(
        decode_db_response(&[0x81, 0xa4, b'k', b'i', b'n', b'd', 0x00]),
        Err(ReplyDecodeError::NamedKindTag)
    ));

    assert!(matches!(
        decode_db_response(&[0x81, 0x63, 0xc0]),
        Err(ReplyDecodeError::NumericDecode(_))
    ));
}

#[test]
fn numeric_alias_cap_error_layer_stays_typed_and_precedes_depth() {
    let mut over_cap = vec![
        0x81, 0x02, 0x82, 0x01, 0xa1, b'x', 0x02, 0x82, 0x00, 0xc0, 0x07, 0xde, 0x03, 0xe9,
    ];
    // Numeric QueryEntry map key is operation slot 0; empty map value keeps
    // the entries minimal while exercising the occurrence cap.
    for _ in 0..1001 {
        over_cap.extend_from_slice(&[0x00, 0x80]);
    }
    assert!(matches!(
        decode_db_request(&over_cap),
        Err(RequestDecodeError::NumericCaps(
            NumericPreflightError::AliasCapExceeded(AliasCollection::Queries)
        ))
    ));
}

#[test]
fn named_alias_cap_diagnostic_matches_standalone_helper_exactly() {
    let mut truncated_key = vec![
        0x81, 0xa5, b'b', b'a', b't', b'c', b'h', 0x81, 0xa7, b'q', b'u', b'e', b'r', b'i', b'e',
        b's', 0xde, 0x03, 0xe9,
    ];
    for _ in 0..1000 {
        truncated_key.extend_from_slice(&[0xa0, 0x80]);
    }
    truncated_key.push(0xa0);
    let standalone = shamir_query_types::validate_request_alias_caps(&truncated_key)
        .unwrap_err()
        .to_string();
    match decode_db_request(&truncated_key) {
        Err(RequestDecodeError::NamedPreflight(error)) => {
            assert_eq!(error.to_string(), standalone);
        }
        other => panic!("expected NamedPreflight cap refusal, got {other:?}"),
    }
}

#[test]
fn numeric_nested_list_id_is_refused_by_typed_decode() {
    let bytes = raw_request_with_list_id(1, true);
    assert!(matches!(
        decode_db_request(&bytes),
        Err(RequestDecodeError::NumericDecode(_))
    ));
}

#[test]
fn numeric_strict_identifier_failures_keep_their_typed_layer() {
    assert!(matches!(
        decode_db_request(&[0x81, 0x63, 0xc0]),
        Err(RequestDecodeError::NumericDecode(
            StrictIdsError::InvalidIdentifier
        ))
    ));
}
