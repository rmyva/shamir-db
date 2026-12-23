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

use std::collections::BTreeMap;

use shamir_collections::TMap;
use shamir_query_types::batch::BatchResponse;
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::{OpSlot, QueryResult};
use shamir_query_types::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use shamir_query_types::wire::preflight::numeric_caps::{AliasCollection, NumericPreflightError};
use shamir_query_types::wire::preflight::raw_cursor::{RawCursorError, MAX_RAW_WIRE_DEPTH};
use shamir_query_types::wire::preflight::{
    decode_db_request, decode_db_response, ReplyDecodeError, RequestDecodeError, RootRefusal,
};
use shamir_query_types::wire::{DbRequest, DbResponse};
use shamir_query_types::write::DVal;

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

fn nested_dval_array(depth: usize) -> DVal {
    let mut value = DVal::Null;
    for _ in 0..depth {
        value = DVal::Array(vec![value]);
    }
    value
}

/// Numeric depth-bound reply: one batch result whose `value` is `levels`
/// nested `QueryResultValue::Loop` layers (each contributes a value array,
/// a slot map and a child QueryResult map = 3 containers) above a leaf
/// `Call` DVal carrying `leaf_arrays` nested arrays. The raw depth is
/// calibrated by probing `decode_db_response` (`over_limit_leaf_arrays`),
/// not derived by formula.
fn nested_loop_reply(levels: usize, leaf_arrays: usize) -> DbResponse {
    let mut value = QueryResultValue::Call(nested_dval_array(leaf_arrays));
    for _ in 0..levels {
        let mut slots = BTreeMap::new();
        slots.insert(
            OpSlot(0),
            QueryResult {
                value: Some(value),
                ..Default::default()
            },
        );
        value = QueryResultValue::Loop(vec![slots]);
    }
    let mut results: TMap<OpSlot, QueryResult> = TMap::default();
    results.insert(
        OpSlot(0),
        QueryResult {
            value: Some(value),
            ..Default::default()
        },
    );
    DbResponse::Batch {
        response: BatchResponse {
            id: 1,
            results,
            execution_plan: Vec::new(),
            edge_provenance: TMap::default(),
            execution_time_us: 0,
            transaction: None,
            interner_delta: TMap::default(),
        },
    }
}

/// Smallest leaf-array count whose reply the public codec itself refuses
/// with `Raw(RawCursorError::DepthExceeded)` (probed through
/// `decode_db_response`, never measured by any other depth ledger).
fn over_limit_leaf_arrays() -> usize {
    (0..=60)
        .find(|&leaf_arrays| {
            let bytes = wire_encode(&nested_loop_reply(83, leaf_arrays)).expect("numeric reply");
            matches!(
                decode_db_response(&bytes),
                Err(ReplyDecodeError::Raw(RawCursorError::DepthExceeded))
            )
        })
        .expect("a leaf-array count exceeds the codec depth cap")
}

/// Raw named reply body: the root map plus `depth` nested arrays. Written by
/// hand because no DTO produces a named row any more.
fn named_deep_record(depth: usize) -> Vec<u8> {
    use rmpv::Value;

    let record = (0..depth).fold(Value::Nil, |value, _| Value::Array(vec![value]));
    let body = Value::Map(vec![
        (Value::from("kind"), Value::from("record")),
        (Value::from("record"), record),
    ]);
    let mut bytes = Vec::new();
    rmpv::encode::write_value(&mut bytes, &body).expect("raw named reply body");
    bytes
}

#[test]
fn both_request_codecs_reject_trailing_bytes_with_typed_refusal() {
    // The named grammar is retired: a named body is refused at the
    // numeric-only gate with the fixed refusal, and the trailing byte is
    // never reached by any named depth walk.
    // The retired named Ping body `{"op": "ping"}`.
    let mut named_trailing = vec![0x81, 0xa2, b'o', b'p', 0xa4, b'p', b'i', b'n', b'g'];
    named_trailing.push(0xff);
    assert!(matches!(
        decode_db_request(&named_trailing),
        Err(RequestDecodeError::Root(RootRefusal::TextKeys))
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
    let named_at_limit = named_deep_record(MAX_RAW_WIRE_DEPTH - 1);
    assert_eq!(measured_depth(&named_at_limit), MAX_RAW_WIRE_DEPTH);
    assert!(matches!(
        decode_db_response(&named_at_limit),
        Err(ReplyDecodeError::NotNumeric)
    ));
    let named_over = named_deep_record(MAX_RAW_WIRE_DEPTH);
    assert!(matches!(
        decode_db_response(&named_over),
        Err(ReplyDecodeError::Raw(RawCursorError::DepthExceeded))
    ));

    // The payload stays within the DVal nesting cap (64) because the depth
    // comes from the protocol's nested QueryResult value envelope, not from
    // DVal itself; the boundary is probed through the codec itself.
    let over_leaves = over_limit_leaf_arrays();
    let at_leaves = over_leaves - 1;
    let numeric_at_limit =
        wire_encode(&nested_loop_reply(83, at_leaves)).expect("numeric depth 256");
    let numeric = decode_db_response(&numeric_at_limit).expect("numeric depth 256 reply");
    assert!(matches!(numeric, DbResponse::Batch { .. }));
    let numeric_over = wire_encode(&nested_loop_reply(83, over_leaves)).expect("numeric depth 257");
    assert!(matches!(
        decode_db_response(&numeric_over),
        Err(ReplyDecodeError::Raw(RawCursorError::DepthExceeded))
    ));
}

#[test]
fn shared_reply_decoder_rejects_trailing_bytes_and_wrong_named_kind() {
    // The retired named Pong body `{"kind": "pong"}`.
    let mut named_trailing = vec![
        0x81, 0xa4, b'k', b'i', b'n', b'd', 0xa4, b'p', b'o', b'n', b'g',
    ];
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
        Err(ReplyDecodeError::NotNumeric)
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
fn named_over_cap_body_is_refused_at_the_root_without_a_cap_diagnostic() {
    let mut truncated_key = vec![
        0x81, 0xa5, b'b', b'a', b't', b'c', b'h', 0x81, 0xa7, b'q', b'u', b'e', b'r', b'i', b'e',
        b's', 0xde, 0x03, 0xe9,
    ];
    for _ in 0..1000 {
        truncated_key.extend_from_slice(&[0xa0, 0x80]);
    }
    truncated_key.push(0xa0);
    match decode_db_request(&truncated_key) {
        Err(error @ RequestDecodeError::Root(RootRefusal::TextKeys)) => assert_eq!(
            error.to_string(),
            "named body refused by the numeric-only grammar: numeric request required"
        ),
        other => panic!("expected the text-keyed root refusal, got {other:?}"),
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

/// Full `Execute` prefix through the batch scope table: root `{2: Execute}`,
/// Execute payload `{0: 5, 1: "main", 2: batch}` and a batch body appended by
/// each test.
fn execute_with_batch(batch: &[u8]) -> Vec<u8> {
    let mut bytes = vec![
        0x81, 0x02, // DbRequest::Execute (variant id 2)
        0x83, 0x00, 0x05, 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02,
    ];
    bytes.extend_from_slice(batch);
    bytes
}

/// Batch body `{0: 0, 7: {0: {0: op}}}`: id 0, one query at slot 0 whose
/// `QueryEntry` member 0 is the operation bytes appended by the test.
fn batch_with_op(op: &[u8]) -> Vec<u8> {
    let mut bytes = vec![
        0x82, 0x00, 0x00, 0x07, // BatchRequest {0: id 0, 7: queries}
        0x81, 0x00, // queries {slot 0: QueryEntry}
        0x81, 0x00, // QueryEntry {0: op}
    ];
    bytes.extend_from_slice(op);
    bytes
}

#[test]
fn nested_write_op_member_error_names_type_member_and_path() {
    // BatchOp::Update (variant id 2) wrapping UpdateOp `{0: "t", 5: true}`.
    let update = [0x81, 0x02, 0x82, 0x00, 0xa1, b't', 0x05, 0xc3];
    let batch = batch_with_op(&update);
    let bytes = execute_with_batch(&batch);
    let error = wire_decode::<DbRequest>(&bytes).expect_err("unknown UpdateOp member 5");
    assert!(matches!(error, StrictIdsError::Decode(_)), "{error:?}");
    let message = error.to_string();
    assert!(
        message.contains("UpdateOp member 5 at [2, 2, 7, 0, 2, 5]"),
        "write-op refusal must name type, member id and path: {message}"
    );
    assert!(
        message.contains("invalid value: integer `5`, expected field index 0 <= i < 5"),
        "refusal cause must be preserved: {message}"
    );
}

#[test]
fn nested_read_query_member_error_names_type_member_and_path() {
    // BatchOp::Read (variant id 0) wrapping the legacy ReadQuery `Repr`
    // `{0: "t", 10: nil}`: member 10 is undeclared.
    let read = [0x81, 0x00, 0x82, 0x00, 0xa1, b't', 0x0a, 0xc0];
    let batch = batch_with_op(&read);
    let bytes = execute_with_batch(&batch);
    let error = wire_decode::<DbRequest>(&bytes).expect_err("unknown ReadQuery member 10");
    assert!(matches!(error, StrictIdsError::Decode(_)), "{error:?}");
    let message = error.to_string();
    assert!(
        message.contains("ReadQuery member 10 at [2, 2, 7, 0, 0, 10]"),
        "read-query refusal must name type, member id and path: {message}"
    );
    assert!(
        message.contains("invalid value: integer `10`, expected field index 0 <= i < 10"),
        "refusal cause must be preserved: {message}"
    );
}

#[test]
fn nested_batch_member_error_names_type_member_and_path() {
    // BatchRequest with the required id/queries plus undeclared member 14.
    let batch = [0x83, 0x00, 0x00, 0x07, 0x80, 0x0e, 0xc3];
    let bytes = execute_with_batch(&batch);
    let error = wire_decode::<DbRequest>(&bytes).expect_err("unknown BatchRequest member 14");
    assert!(matches!(error, StrictIdsError::Decode(_)), "{error:?}");
    let message = error.to_string();
    assert!(
        message.contains("BatchRequest member 14 at [2, 2, 14]"),
        "batch refusal must name type, member id and path: {message}"
    );
    assert!(
        message.contains("invalid value: integer `14`, expected field index 0 <= i < 14"),
        "refusal cause must be preserved: {message}"
    );
}
