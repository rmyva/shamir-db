//! Exact-byte oracle for `SetTableSchemaOp`.

use crate::admin::{ConstraintsDto, FieldRuleDto, SetTableSchemaOp};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode, StrictIdsError};

fn minimal() -> SetTableSchemaOp {
    SetTableSchemaOp {
        set_table_schema: "users".into(),
        repo: "main".into(),
        schema: vec![],
        expected_version: None,
    }
}

fn full() -> SetTableSchemaOp {
    SetTableSchemaOp {
        set_table_schema: "users".into(),
        repo: "main".into(),
        schema: vec![FieldRuleDto {
            path: vec!["name".into()],
            r#type: "string".into(),
            constraints: ConstraintsDto {
                required: Some(true),
                min_len: Some(2),
                ..ConstraintsDto::default()
            },
            keyset_safe: false,
        }],
        expected_version: Some(3),
    }
}

/// 42 bytes: map3, set_table_schema/users (23), repo/main (10),
/// schema/empty-array (8). `expected_version=None` is omitted.
const MINIMAL_NAMED: &[u8] = &[
    0x83, // three written members
    0xb0, b's', b'e', b't', b'_', b't', b'a', b'b', b'l', b'e', b'_', b's', b'c', b'h', b'e', b'm',
    b'a', 0xa5, b'u', b's', b'e', b'r', b's', // set_table_schema: users
    0xa4, b'r', b'e', b'p', b'o', 0xa4, b'm', b'a', b'i', b'n', // repo: main
    0xa6, b's', b'c', b'h', b'e', b'm', b'a', 0x90, // schema: []
];

/// 16 bytes: map3 + id0/users (7) + id1/main (6) + id2/empty array (2).
const MINIMAL_NUMERIC: &[u8] = &[
    0x83, // three written members
    0x00, 0xa5, b'u', b's', b'e', b'r', b's', // 0 set_table_schema: users
    0x01, 0xa4, b'm', b'a', b'i', b'n', // 1 repo: main
    0x02, 0x90, // 2 schema: []
];

/// 103 bytes: map4; operation key/value 23, repo pair 10, schema
/// pair 51 (one-array item is the exact 43-byte SIMPLE_NAMED FieldRuleDto
/// fixture from `ddl_side/field_rule_tests.rs`), version pair 18.
const FULL_NAMED: &[u8] = &[
    0x84, // four written members
    0xb0, b's', b'e', b't', b'_', b't', b'a', b'b', b'l', b'e', b'_', b's', b'c', b'h', b'e', b'm',
    b'a', 0xa5, b'u', b's', b'e', b'r', b's', // set_table_schema
    0xa4, b'r', b'e', b'p', b'o', 0xa4, b'm', b'a', b'i', b'n', // repo
    0xa6, b's', b'c', b'h', b'e', b'm', b'a', 0x91, // schema: one rule
    0x84, // SIMPLE_NAMED FieldRuleDto begins, map4
    0xa4, b'p', b'a', b't', b'h', 0x91, 0xa4, b'n', b'a', b'm', b'e', // path
    0xa4, b't', b'y', b'p', b'e', 0xa6, b's', b't', b'r', b'i', b'n', b'g', // type
    0xa8, b'r', b'e', b'q', b'u', b'i', b'r', b'e', b'd', 0xc3, // required
    0xa7, b'm', b'i', b'n', b'_', b'l', b'e', b'n', 0x02, // min_len
    0xb0, b'e', b'x', b'p', b'e', b'c', b't', b'e', b'd', b'_', b'v', b'e', b'r', b's', b'i', b'o',
    b'n', 0x03, // expected_version: 3
];

/// 38 bytes: map4, id0/users (7), id1/main (6), id2 plus array and
/// SIMPLE_NUMERIC fixture (22), id3/version 3 (2).
const FULL_NUMERIC: &[u8] = &[
    0x84, // four written members
    0x00, 0xa5, b'u', b's', b'e', b'r', b's', // 0 set_table_schema: users
    0x01, 0xa4, b'm', b'a', b'i', b'n', // 1 repo: main
    0x02, 0x91, // 2 schema: one rule
    0x84, // SIMPLE_NUMERIC FieldRuleDto begins, map4
    0x00, 0x91, 0xa4, b'n', b'a', b'm', b'e', // path
    0x01, 0xa6, b's', b't', b'r', b'i', b'n', b'g', // type
    0x03, 0xc3, // required
    0x0a, 0x02, // min_len
    0x03, 0x03, // 3 expected_version: 3
];

#[test]
fn set_table_schema_minimal_has_exact_named_and_numeric_bytes() {
    let value = minimal();
    assert_eq!(rmp_serde::to_vec_named(&value).unwrap(), MINIMAL_NAMED);
    assert_eq!(MINIMAL_NAMED.len(), 42);
    assert_eq!(
        rmp_serde::from_slice::<SetTableSchemaOp>(MINIMAL_NAMED).unwrap(),
        value
    );
    assert_eq!(wire_encode(&value).unwrap(), MINIMAL_NUMERIC);
    assert_eq!(MINIMAL_NUMERIC.len(), 16);
    assert_eq!(
        wire_decode::<SetTableSchemaOp>(MINIMAL_NUMERIC).unwrap(),
        value
    );
}

#[test]
fn set_table_schema_full_has_exact_named_and_numeric_bytes() {
    let value = full();
    assert_eq!(rmp_serde::to_vec_named(&value).unwrap(), FULL_NAMED);
    assert_eq!(FULL_NAMED.len(), 103);
    assert_eq!(
        rmp_serde::from_slice::<SetTableSchemaOp>(FULL_NAMED).unwrap(),
        value
    );
    assert_eq!(wire_encode(&value).unwrap(), FULL_NUMERIC);
    assert_eq!(FULL_NUMERIC.len(), 38);
    assert_eq!(
        wire_decode::<SetTableSchemaOp>(FULL_NUMERIC).unwrap(),
        value
    );
    let rule = &value.schema[0];
    assert_eq!(rmp_serde::to_vec_named(rule).unwrap().len(), 43);
    assert_eq!(wire_encode(rule).unwrap().len(), 20);
    assert!(!is_wire_mode());
}

#[test]
fn set_table_schema_rejects_unknown_and_positional_payloads() {
    // Named deny_unknown_fields: undeclared member `bogus` on real shape (45 bytes).
    let named_unknown = [
        0x84, 0xb0, b's', b'e', b't', b'_', b't', b'a', b'b', b'l', b'e', b'_', b's', b'c', b'h',
        b'e', b'm', b'a', 0xa1, b't', 0xa4, b'r', b'e', b'p', b'o', 0xa4, b'm', b'a', b'i', b'n',
        0xa6, b's', b'c', b'h', b'e', b'm', b'a', 0x90, 0xa5, b'b', b'o', b'g', b'u', b's', 0xc2,
    ];
    assert!(rmp_serde::from_slice::<SetTableSchemaOp>(&named_unknown).is_err());
    // Numeric id 4 is undeclared (known ids are 0..3; 14 bytes).
    let error = wire_decode::<SetTableSchemaOp>(&[
        0x84, 0x00, 0xa1, b't', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x90, 0x04, 0xc0,
    ])
    .unwrap_err();
    assert!(
        typed_error_contract::matches(&error, Expected::Decode),
        "{error:?}"
    );
    assert!(
        format!("{error:?}")
            .contains("invalid value: integer `4`, expected field index 0 <= i < 4"),
        "{error:?}"
    );
    // Top-level positional payload (10 bytes): id-keyed struct requires a map.
    let error = wire_decode::<SetTableSchemaOp>(&[
        0x94, 0xa1, b't', 0xa4, b'm', b'a', b'i', b'n', 0x90, 0x03,
    ])
    .unwrap_err();
    assert!(
        matches!(error, StrictIdsError::PositionalStruct),
        "{error:?}"
    );
    assert!(!is_wire_mode());
}
