//! Exact-byte oracle for `AddSchemaRuleOp`.

use crate::admin::{AddSchemaRuleOp, ConstraintsDto, FieldRuleDto};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode, StrictIdsError};

fn value() -> AddSchemaRuleOp {
    AddSchemaRuleOp {
        add_schema_rule: "users".into(),
        repo: "main".into(),
        rule: FieldRuleDto {
            path: vec!["name".into()],
            r#type: "string".into(),
            constraints: ConstraintsDto {
                required: Some(true),
                min_len: Some(2),
                ..ConstraintsDto::default()
            },
            keyset_safe: false,
        },
    }
}

/// 81 bytes: map3 + `add_schema_rule`/`users` (22) + repo/main (10) +
/// rule key and pinned SIMPLE_NAMED fragment (48). Nested rule is the
/// exact 43-byte fixture in `ddl_side/field_rule_tests.rs`.
const NAMED: &[u8] = &[
    0x83, // three operation members
    0xaf, b'a', b'd', b'd', b'_', b's', b'c', b'h', b'e', b'm', b'a', b'_', b'r', b'u', b'l', b'e',
    0xa5, b'u', b's', b'e', b'r', b's', // add_schema_rule: users
    0xa4, b'r', b'e', b'p', b'o', 0xa4, b'm', b'a', b'i', b'n', // repo: main
    0xa4, b'r', b'u', b'l', b'e', // rule key
    0x84, // pinned SIMPLE_NAMED rule starts: map4
    0xa4, b'p', b'a', b't', b'h', 0x91, 0xa4, b'n', b'a', b'm', b'e', // path
    0xa4, b't', b'y', b'p', b'e', 0xa6, b's', b't', b'r', b'i', b'n', b'g', // type
    0xa8, b'r', b'e', b'q', b'u', b'i', b'r', b'e', b'd', 0xc3, // required
    0xa7, b'm', b'i', b'n', b'_', b'l', b'e', b'n', 0x02, // min_len
];

/// 35 bytes: map3 + id0 users (7) + id1 main (6) + id2 plus the
/// exact 20-byte SIMPLE_NUMERIC FieldRuleDto fixture.
const NUMERIC: &[u8] = &[
    0x83, // three operation members
    0x00, 0xa5, b'u', b's', b'e', b'r', b's', // 0 add_schema_rule: users
    0x01, 0xa4, b'm', b'a', b'i', b'n', // 1 repo: main
    0x02, // 2 rule: pinned SIMPLE_NUMERIC begins
    0x84, // rule map4
    0x00, 0x91, 0xa4, b'n', b'a', b'm', b'e', // path
    0x01, 0xa6, b's', b't', b'r', b'i', b'n', b'g', // type
    0x03, 0xc3, // required
    0x0a, 0x02, // min_len
];

#[test]
fn add_schema_rule_exact_named_and_numeric_bytes() {
    let value = value();
    assert_eq!(rmp_serde::to_vec_named(&value).unwrap(), NAMED);
    assert_eq!(NAMED.len(), 81);
    assert_eq!(
        rmp_serde::from_slice::<AddSchemaRuleOp>(NAMED).unwrap(),
        value
    );
    assert_eq!(wire_encode(&value).unwrap(), NUMERIC);
    assert_eq!(NUMERIC.len(), 35);
    assert_eq!(wire_decode::<AddSchemaRuleOp>(NUMERIC).unwrap(), value);
    let rule = value.rule;
    assert_eq!(rmp_serde::to_vec_named(&rule).unwrap().len(), 43);
    assert_eq!(wire_encode(&rule).unwrap().len(), 20);
    assert!(!is_wire_mode());
}

#[test]
fn add_schema_rule_rejects_unknown_and_positional_payloads() {
    // Named deny_unknown_fields: actual undeclared key `bogus` (60 bytes).
    let named_unknown = [
        0x84, 0xaf, b'a', b'd', b'd', b'_', b's', b'c', b'h', b'e', b'm', b'a', b'_', b'r', b'u',
        b'l', b'e', 0xa1, b't', 0xa4, b'r', b'e', b'p', b'o', 0xa4, b'm', b'a', b'i', b'n', 0xa4,
        b'r', b'u', b'l', b'e', 0x84, 0xa4, b'p', b'a', b't', b'h', 0x90, 0xa4, b't', b'y', b'p',
        b'e', 0xa6, b's', b't', b'r', b'i', b'n', b'g', 0xa5, b'b', b'o', b'g', b'u', b's', 0xc2,
    ];
    assert!(rmp_serde::from_slice::<AddSchemaRuleOp>(&named_unknown).is_err());
    // Numeric id 3 is beyond the declared id range 0..2 (33 bytes).
    let error = wire_decode::<AddSchemaRuleOp>(&[
        0x84, 0x00, 0xa1, b't', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x84, 0x00, 0x91, 0xa4,
        b'n', b'a', b'm', b'e', 0x01, 0xa6, b's', b't', b'r', b'i', b'n', b'g', 0x03, 0xc3, 0x0a,
        0x02, 0x03, 0xc0,
    ])
    .unwrap_err();
    assert!(
        typed_error_contract::matches(&error, Expected::Decode),
        "{error:?}"
    );
    assert!(
        format!("{error:?}")
            .contains("invalid value: integer `3`, expected field index 0 <= i < 3"),
        "{error:?}"
    );
    // Top-level positional payload (9 bytes): id-keyed struct requires a map.
    let error =
        wire_decode::<AddSchemaRuleOp>(&[0x93, 0xa1, b't', 0xa4, b'm', b'a', b'i', b'n', 0x80])
            .unwrap_err();
    assert!(
        matches!(error, StrictIdsError::PositionalStruct),
        "{error:?}"
    );
    assert!(!is_wire_mode());
}
