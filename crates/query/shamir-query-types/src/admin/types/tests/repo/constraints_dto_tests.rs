//! Serde round-trip tests for `ConstraintsDto.default` (③.2c: extended from
//! Phase ②.4b literal-only to expression).
//!
//! Invariants under test:
//! - `default: Some(FilterValue::Int(42))` round-trips through msgpack unchanged.
//! - The member key is the numeric id 9 on the wire codec and the field name on
//!   the direct serializer; the value is the tagged numeric form on both.
//! - Expression FilterValue (function call) also round-trips through msgpack.
//! - `default: Some(...)` is emitted on the wire (NOT skipped).
//! - A legacy `ConstraintsDto` stored WITHOUT `default` deserializes to
//!   `None` (so existing persisted schemas do not change shape on reload).
//! - `default: None` is omitted from the wire (`skip_serializing_if`).

use crate::admin::{ConstraintsDto, FieldRuleDto};
use crate::filter::{FilterValue, FnCall};
use shamir_types::mpack;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

// ── helpers ─────────────────────────────────────────────────────────────────

#[test]
fn field_rule_rejects_unknown_constraint() {
    // The numeric contract admits only declaration-slot keys; a payload
    // spelling constraints by name (including the typo'd `requird`) is
    // refused outright instead of being matched as an unknown field.
    let value = mpack!({
        "add_schema_rule": "users",
        "rule": {
            "path": ["name"],
            "type": "string",
            "requird": true
        }
    });
    let bytes = rmp_serde::to_vec_named(&value).unwrap();
    assert!(crate::wire::codec::wire_decode::<crate::batch::BatchOp>(&bytes).is_err());
    assert!(rmp_serde::from_slice::<crate::batch::BatchOp>(&bytes).is_err());
}

#[test]
fn field_rule_requires_numeric_serialization() {
    let rule = FieldRuleDto {
        path: crate::read::IdPath::new(vec![crate::read::FieldId::new(1).unwrap()]).unwrap(),
        r#type: "string".to_string(),
        constraints: ConstraintsDto {
            required: Some(true),
            min_len: Some(2),
            ..ConstraintsDto::default()
        },
        keyset_safe: false,
    };
    let named: &[u8] = b"\x84\xa4path\x91\x01\xa4type\xa6string\xa8required\xc3\xa7min_len\x02";
    assert!(
        crate::wire::codec::wire_decode::<FieldRuleDto>(named).is_err(),
        "named form is refused by the numeric wire decoder"
    );
    let expected: &[u8] = b"\x84\x00\x91\x01\x01\xa6string\x03\xc3\x0a\x02";
    let bytes = crate::wire::codec::wire_encode(&rule).unwrap();
    assert_eq!(bytes, expected);
    let decoded: FieldRuleDto = crate::wire::codec::wire_decode(expected).unwrap();
    assert_eq!(decoded, rule);
}

/// Serialize → decode to `QueryValue` (the wire-level view).
fn wire(c: &ConstraintsDto) -> QueryValue {
    let bytes = rmp_serde::to_vec_named(c).expect("serialize");
    rmp_serde::from_slice(&bytes).expect("QueryValue decode")
}

/// Serialize → deserialize round-trip.
fn round_trip(c: &ConstraintsDto) -> ConstraintsDto {
    let bytes = rmp_serde::to_vec_named(c).expect("serialize");
    rmp_serde::from_slice(&bytes).expect("deserialize")
}

#[test]
fn constraints_one_of_uses_literal_dval_numeric_values() {
    let field = crate::read::FieldId::new(300).unwrap();
    let mut document = shamir_types::types::common::TMap::default();
    document.insert(field, crate::ops::write::DVal::Int(42));
    let c = ConstraintsDto {
        one_of: Some(vec![
            crate::ops::write::DVal::Int(1),
            crate::ops::write::DVal::Map(document),
        ]),
        ..ConstraintsDto::default()
    };
    let bytes = crate::wire::codec::wire_encode(&c).expect("numeric DVal one_of encoding");
    assert!(bytes
        .windows(4)
        .any(|window| window == [0xc4, 0x02, 0x2c, 0x01]));
    assert_eq!(
        crate::wire::codec::wire_decode::<ConstraintsDto>(&bytes).unwrap(),
        c
    );
    let named = rmp_serde::to_vec_named(&mpack!({ "one_of": [1] })).unwrap();
    assert!(
        crate::wire::codec::wire_decode::<ConstraintsDto>(&named).is_err(),
        "named form is refused by the numeric wire decoder"
    );
}

// ── default round-trip + wire shape (literal defaults, ②.4b regression) ─────

/// The only member is `default` holding exactly `value`: keyed by name on the
/// direct serializer and by the numeric id 9 on the wire codec.
fn assert_default_bytes(c: &ConstraintsDto, value: &[u8]) {
    let direct = [b"\x81\xa7default".as_slice(), value].concat();
    assert_eq!(rmp_serde::to_vec_named(c).unwrap(), direct, "direct");
    let wire = [[0x81, 0x09].as_slice(), value].concat();
    assert_eq!(
        crate::wire::codec::wire_encode(c).unwrap(),
        wire,
        "wire codec"
    );
}

/// `default: Some(FilterValue::Int(42))` is member 9 holding the tagged
/// integer `{2: 42}` and survives a msgpack round-trip.
#[test]
fn constraints_default_int_round_trip() {
    let c = ConstraintsDto {
        default: Some(FilterValue::Int(42)),
        ..ConstraintsDto::default()
    };
    assert_default_bytes(&c, &[0x81, 0x02, 0x2a]);
    assert_eq!(round_trip(&c), c);
}

/// `default: Some(FilterValue::String(...))` is member 9 holding `{5: text}` —
/// proves the field carries any literal FilterValue variant.
#[test]
fn constraints_default_str_round_trip() {
    let c = ConstraintsDto {
        default: Some(FilterValue::String("guest".to_string())),
        ..ConstraintsDto::default()
    };
    assert_default_bytes(&c, b"\x81\x05\xa5guest");
    assert_eq!(round_trip(&c), c);
}

/// `default: None` is OMITTED from the wire (`skip_serializing_if`).
#[test]
fn constraints_default_absent_when_none() {
    let c = ConstraintsDto::default();
    let qv = wire(&c);
    assert!(
        qv.get("default").is_none(),
        "default must be absent when None, got: {qv:?}"
    );
}

/// A legacy map WITHOUT a `default` key deserializes to `default: None`
/// (existing persisted schemas do not change shape on reload).
#[test]
fn constraints_default_legacy_absent_becomes_none() {
    // Hand-build a minimal wire map with only `required` set (no `default`).
    let mut m = new_map::<String, QueryValue>();
    m.insert("required".to_string(), QueryValue::Bool(true));
    let legacy = QueryValue::Map(m);
    let bytes = rmp_serde::to_vec_named(&legacy).expect("serialize map");
    let c: ConstraintsDto = rmp_serde::from_slice(&bytes).expect("deserialize");
    assert_eq!(c.required, Some(true));
    assert!(
        c.default.is_none(),
        "legacy default must be None, got: {:?}",
        c.default
    );
}

// ── expression defaults (③.2c) ───────────────────────────────────────────────

/// `default: Some(FilterValue::FnCall(...))` round-trips through msgpack,
/// proving expression defaults can be stored and recovered from the catalogue.
#[test]
fn constraints_default_fn_call_expression_round_trip() {
    let c = ConstraintsDto {
        default: Some(FilterValue::FnCall {
            call: FnCall::simple("strings/upper"),
        }),
        ..ConstraintsDto::default()
    };
    let rt = round_trip(&c);
    assert_eq!(
        rt.default, c.default,
        "expression default must round-trip unchanged"
    );
    // Member 9 holds FilterValue::FnCall = {9: {0: call}}, call = {0: name}.
    assert_default_bytes(&c, b"\x81\x09\x81\x00\x81\x00\xadstrings/upper");
}
