//! Raw-byte-preserving unresolved carrier controls (FW-2).
//!
//! `QueryResult::decode_preserving_value` and the raw sub-batch / loop
//! decode keep the EXACT original MessagePack bytes of `value` payloads in
//! [`QueryResultValue::UnresolvedRaw`]; `resolve` dispatches those bytes to
//! `QueryResultValue::decode` without re-encoding. Every bytes-pair test
//! below proves the §A rule on the ORIGINAL bytes: a signed-positive marker
//! (`d0 xx`, nonnegative payload) is refused by the strict typed decoder,
//! while the shortest unsigned marker (`xx`) is accepted.
//!
//! All bytes are exact MessagePack wire shapes; assertions go through the
//! public `wire_decode` / `decode_preserving_value` / `resolve_value` APIs
//! — no forged helpers, no re-encoding anywhere in the chain.

use std::collections::BTreeMap;

use crate::ops::write::operand::DVal;
use crate::read::core::results::query_result::{QueryResultValue, QueryResultValueKind};
use crate::read::OpSlot;
use crate::read::QueryResult;
use crate::wire::codec::wire_decode;
use crate::wire::codec::wire_encode;

fn nested_query_result(depth: usize) -> QueryResult {
    let mut child = QueryResult::default();
    for _ in 0..depth {
        let mut children = BTreeMap::new();
        children.insert(OpSlot(1), child);
        child = QueryResult::with_value(QueryResultValue::SubBatch(children));
    }
    child
}

fn resolve_nested_sub_batches(result: &mut QueryResult) {
    if result.value.is_none() {
        return;
    }
    result
        .resolve_value(QueryResultValueKind::SubBatch)
        .expect("nested sub-batch must resolve");
    if let Some(QueryResultValue::SubBatch(children)) = result.value.as_mut() {
        for child in children.values_mut() {
            resolve_nested_sub_batches(child);
        }
    }
}

fn sub_batch_depth(result: &QueryResult) -> usize {
    match &result.value {
        Some(QueryResultValue::SubBatch(children)) => {
            1 + children.values().map(sub_batch_depth).max().unwrap_or(0)
        }
        _ => 0,
    }
}

#[test]
fn deep_query_result_sub_batch_cycle_round_trips_at_depth_six() {
    let original = nested_query_result(6);
    let bytes = wire_encode(&original).unwrap();
    let mut decoded = QueryResult::decode_preserving_value(&bytes).expect("raw decode");
    resolve_nested_sub_batches(&mut decoded);
    assert_eq!(sub_batch_depth(&decoded), 6);
    assert_eq!(decoded, original);
    assert!(wire_decode::<QueryResult>(&bytes).is_ok());
}

/// Parent `QueryResult` wire map `{1: [], 4: value}` (member 1 `records` is
/// required and empty; member 4 is the value wire slot).
fn parent_bytes(value_payload: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0x82, 0x01, 0x90, 0x04];
    bytes.extend_from_slice(value_payload);
    bytes
}

/// The raw carrier preserves the payload bytes EXACTLY: a signed-positive
/// `d0 05` stays `d0 05` (never canonically re-encoded to `05`), and the
/// generic `wire_decode` ingress still yields the lossy
/// `Unresolved(rmpv::Value)` carrier unchanged.
#[test]
fn raw_carrier_preserves_exact_bytes() {
    let bytes = parent_bytes(&[0xd0, 0x05]);

    let raw = QueryResult::decode_preserving_value(&bytes).expect("raw decode must succeed");
    assert_eq!(
        raw.value,
        Some(QueryResultValue::UnresolvedRaw(vec![0xd0, 0x05])),
        "exact original bytes must be preserved, including the signed marker"
    );

    // Generic ingress is unchanged: lossy rmpv buffering, same scalar value.
    let generic = wire_decode::<QueryResult>(&bytes).expect("generic decode must succeed");
    assert_eq!(
        generic.value,
        Some(QueryResultValue::Unresolved(rmpv::Value::from(5i64))),
        "generic ingress keeps rmpv semantics for signed-positive scalars"
    );
}

/// A preserved signed-positive CALL scalar still resolves as legal `Int`
/// data (§A: scalar-value rules do not change; only identifiers are
/// marker-strict).
#[test]
fn preserved_signed_positive_scalar_resolves_as_call_int() {
    let bytes = parent_bytes(&[0xd0, 0x05]);
    let mut result = QueryResult::decode_preserving_value(&bytes).expect("raw decode must succeed");
    result
        .resolve_value(QueryResultValueKind::Call)
        .expect("signed-positive scalar is legal Int data in a CALL value");
    assert_eq!(
        result.value,
        Some(QueryResultValue::Call(DVal::Int(5))),
        "exact bytes dispatched to the DVal decoder, resolved as Int(5)"
    );
}

/// Grant tag-9 bytes pair through the raw carrier: grant `{0: true, 1: 1,
/// 2: sub}` with `sub` (member 2, the granted stream identifier) carrying a
/// signed-positive marker (`d0 07`) is
/// REFUSED at resolve — no canonical re-encode can launder it to `07` —
/// while the unsigned fixint marker (`07`) is accepted.
#[test]
fn grant_sub_identifier_signed_marker_refused_unsigned_accepted() {
    // tag 9 grant payload {0: true, 1: 1, 2: sub}
    let signed_payload = [0x81, 0x09, 0x83, 0x00, 0xc3, 0x01, 0x01, 0x02, 0xd0, 0x07];
    let mut signed = QueryResult::decode_preserving_value(&parent_bytes(&signed_payload))
        .expect("raw decode buffers the payload unchanged");
    let error = signed
        .resolve_value(QueryResultValueKind::Grant)
        .expect_err("signed-positive sub identifier must be refused on original bytes");
    assert!(
        !error.contains("\u{7}"),
        "error text must never echo raw/untrusted bytes"
    );

    // Same shape, unsigned shortest marker `07`.
    let unsigned_payload = [0x81, 0x09, 0x83, 0x00, 0xc3, 0x01, 0x01, 0x02, 0x07];
    let mut unsigned = QueryResult::decode_preserving_value(&parent_bytes(&unsigned_payload))
        .expect("raw decode must succeed");
    assert_eq!(
        unsigned.value,
        Some(QueryResultValue::UnresolvedRaw(unsigned_payload.to_vec())),
        "payload bytes preserved exactly before resolution"
    );
    unsigned
        .resolve_value(QueryResultValueKind::Grant)
        .expect("unsigned sub identifier must be accepted");
    assert!(
        matches!(unsigned.value, Some(QueryResultValue::Grant(_))),
        "resolution replaces the raw carrier with the typed grant"
    );
}

/// Tag-10 unsubscribe grant through the raw carrier: exact payload bytes
/// preserved; resolution dispatches the original bytes to the strict
/// decoder.
#[test]
fn unsubscribe_grant_raw_carrier_round_trip() {
    // {10: {0: true, 1: 7}} — active flag and granted sub identifier are both required.
    let payload = [0x81, 0x0a, 0x82, 0x00, 0xc3, 0x01, 0x07];
    let mut result = QueryResult::decode_preserving_value(&parent_bytes(&payload))
        .expect("raw decode must succeed");
    result
        .resolve_value(QueryResultValueKind::Grant)
        .expect("tag-10 grant must resolve from original bytes");
    assert!(matches!(result.value, Some(QueryResultValue::Grant(_))));
}

/// Nested sub-batch children preserve their own value bytes: the parent
/// resolves as SubBatch, and the child's value slot keeps its EXACT payload
/// bytes (here a signed-positive `d0 05`) for its own later resolution.
#[test]
fn nested_sub_batch_child_preserves_value_bytes() {
    // parent {1: [], 4: {1: child}}; child {1: [], 4: d0 05}
    let mut bytes = vec![0x82, 0x01, 0x90, 0x04];
    // sub-batch map(1) {1: child}
    bytes.extend_from_slice(&[0x81, 0x01]);
    // child map(2) {1: [], 4: d0 05}
    bytes.extend_from_slice(&[0x82, 0x01, 0x90, 0x04, 0xd0, 0x05]);

    let mut result =
        QueryResult::decode_preserving_value(&bytes).expect("raw parent decode must succeed");
    result
        .resolve_value(QueryResultValueKind::SubBatch)
        .expect("sub-batch resolution must succeed");
    let QueryResultValue::SubBatch(children) = result.value.as_ref().expect("value present") else {
        panic!("expected SubBatch");
    };
    let child = children.get(&OpSlot(1)).expect("child slot 1");
    assert_eq!(
        child.value,
        Some(QueryResultValue::UnresolvedRaw(vec![0xd0, 0x05])),
        "child value bytes must be preserved exactly, not re-encoded"
    );
}

/// Loop iterations preserve child value bytes the same way.
#[test]
fn loop_iteration_child_preserves_value_bytes() {
    // parent {1: [], 4: [ {1: child} ]}; child {1: [], 4: c4 02 ab cd}
    let mut bytes = vec![0x82, 0x01, 0x90, 0x04];
    // array(1)
    bytes.push(0x91);
    // iteration map(1) {1: child}
    bytes.extend_from_slice(&[0x81, 0x01]);
    // child map(2) {1: [], 4: BIN(2) ab cd}
    bytes.extend_from_slice(&[0x82, 0x01, 0x90, 0x04, 0xc4, 0x02, 0xab, 0xcd]);

    let mut result =
        QueryResult::decode_preserving_value(&bytes).expect("raw parent decode must succeed");
    result
        .resolve_value(QueryResultValueKind::Loop)
        .expect("loop resolution must succeed");
    let QueryResultValue::Loop(iterations) = result.value.as_ref().expect("value present") else {
        panic!("expected Loop");
    };
    let child = iterations[0].get(&OpSlot(1)).expect("child");
    assert_eq!(
        child.value,
        Some(QueryResultValue::UnresolvedRaw(vec![
            0xc4, 0x02, 0xab, 0xcd
        ])),
        "BIN child value bytes preserved exactly"
    );
}

/// Truncated unsigned-integer key markers of every width return an error
/// (never panic): read_key bounds-checks each width before any slicing.
#[test]
fn truncated_unsigned_key_markers_return_err_not_panic() {
    for frame in [
        &[0x81, 0xcc][..],
        &[0x81, 0xcd][..],
        &[0x81, 0xce, 0x00][..],
        &[0x81, 0xcf, 0x00, 0x00][..],
    ] {
        assert!(
            QueryResult::decode_preserving_value(frame).is_err(),
            "truncated key frame must error, not panic: {frame:?}"
        );
    }
}

/// Rule-record member 12 (`default: Option<FilterValue>`) with a
/// `FilterValue::FieldRef` whose `IdPath` carries a signed-positive
/// `FieldId` is refused by the strict typed record decoder directly on the
/// original bytes (records are never buffered, so no laundering exists
/// there; the raw carrier extends the same exactness to the VALUE slot,
/// where the generic contextual guards do not arm member 12).
///
/// FieldRef wire form: `{7: {0: IdPath}}`; rule record members used:
/// `0` path, `1` type, `12` default.
#[test]
fn rule_member12_field_ref_signed_field_id_refused_unsigned_accepted() {
    // GET receipt records are decoded from original bytes inside a child
    // QueryResult; member 12 FieldRef {7:{0:[fieldId]}}.
    let build_child = |field_id: &[u8]| -> Vec<u8> {
        let mut child = vec![0x81, 0x01]; // records array(1) follows
        child.push(0x91);
        // record map(1) {18: body}
        child.extend_from_slice(&[0x81, 0x12]);
        // body map(2) {0: 55, 1: get-payload}
        child.extend_from_slice(&[0x82, 0x00, 0x37, 0x01]);
        // get payload map(4) {0: table "t", 1: repo "r", 2: schema array(1), 3: version 1}
        child.extend_from_slice(&[0x84, 0x00, 0xa1, b't', 0x01, 0xa1, b'r', 0x02, 0x91]);
        // rule record map(3): {0: path, 1: "s" type, 12: {7: {0: [field_id]}}}
        child.extend_from_slice(&[0x83, 0x00, 0x91, 0x05, 0x01, 0xa1, b's', 0x0c]);
        child.extend_from_slice(&[0x81, 0x07, 0x81, 0x00, 0x91]);
        child.extend_from_slice(field_id);
        // member 3: schema_version (required, no default)
        child.extend_from_slice(&[0x03, 0x01]);
        child
    };

    // Raw path: parent {1: [], 4: {1: child}} — child bytes preserved, and
    // the signed `FieldId` is refused when the child decodes from its own
    // original bytes.
    let mut signed_parent = vec![0x82, 0x01, 0x90, 0x04, 0x81, 0x01];
    signed_parent.extend_from_slice(&build_child(&[0xd0, 0x09]));
    let mut signed =
        QueryResult::decode_preserving_value(&signed_parent).expect("parent buffers raw bytes");
    let error = signed
        .resolve_value(QueryResultValueKind::SubBatch)
        .expect_err("signed FieldId in rule member 12 must be refused at child decode");
    assert!(
        !error.contains("d0"),
        "error text must never echo raw/untrusted bytes"
    );

    let mut unsigned_parent = vec![0x82, 0x01, 0x90, 0x04, 0x81, 0x01];
    unsigned_parent.extend_from_slice(&build_child(&[0x09]));
    let mut unsigned = QueryResult::decode_preserving_value(&unsigned_parent)
        .expect("unsigned FieldId in rule member 12 FieldRef must be accepted");
    // `unsigned` is the PARENT result: its value slot (4) holds the sub-batch
    // whose child receipt record decoded strictly from the child's own
    // original bytes.
    unsigned
        .resolve_value(QueryResultValueKind::SubBatch)
        .expect("unsigned FieldId in rule member 12 must be accepted");
    assert!(
        matches!(unsigned.value, Some(QueryResultValue::SubBatch(_))),
        "resolution yields the typed sub-batch with the strict child decode"
    );
}

/// Raw carrier refuses serialization before resolution (honest wire API:
/// unresolved bytes are never emitted).
#[test]
fn raw_carrier_refuses_serialization() {
    let value = QueryResultValue::UnresolvedRaw(vec![0xd0, 0x05]);
    let result = QueryResult::with_value(value);
    let error = crate::wire::codec::wire_encode(&result)
        .expect_err("unresolved raw carrier must refuse serialization");
    assert!(
        error.to_string().contains("resolved"),
        "unexpected error: {error}"
    );
}
