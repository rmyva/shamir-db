//! Exact-byte twin oracle for [`CreateTableOp`] (wire-dict-4, C4k-2).
//!
//! Plain derived struct, `deny_unknown_fields` (`admin/types/db/
//! table_ops.rs:16`). Wire ids follow declaration order:
//! create_table=0, repo=1, if_not_exists=2 (skip `false`),
//! retention=3 (skip `None`), schema=4 (skip `None`). `repo` has a
//! deserialize default `"main"` but NO skip attr — it is ALWAYS
//! serialized in both modes. Named keys: create_table (12 = 0xac),
//! repo (4 = 0xa4), if_not_exists (13 = 0xad), retention (9 = 0xa9),
//! schema (6 = 0xa6). Numeric fixmap header = number of WRITTEN
//! fields (holes collapse, `indexed_keys.rs`; same shape the
//! execute oracle pins for `ReadQuery`/`InsertOp`).

use crate::admin::{ConstraintsDto, CreateTableOp, FieldRuleDto, Retention};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode, StrictIdsError};

fn minimal() -> CreateTableOp {
    CreateTableOp {
        create_table: "t".into(),
        repo: "main".into(),
        if_not_exists: false,
        retention: None,
        schema: None,
    }
}

/// Fully populated: every optional member present. The nested schema
/// rule is the exact `simple_rule` value whose named bytes are pinned
/// by `ddl_side/field_rule_tests.rs` (`SIMPLE_NAMED`, 43 bytes) and
/// whose numeric bytes are `SIMPLE_NUMERIC` (20 bytes).
fn full() -> CreateTableOp {
    CreateTableOp {
        create_table: "users".into(),
        repo: "hot".into(),
        if_not_exists: true,
        retention: Some(Retention {
            max_age_secs: Some(3600),
            max_count: Some(0),
            min_count: None,
        }),
        schema: Some(vec![FieldRuleDto {
            path: vec!["name".into()],
            r#type: "string".into(),
            constraints: ConstraintsDto {
                required: Some(true),
                min_len: Some(2),
                ..ConstraintsDto::default()
            },
            keyset_safe: false,
        }]),
    }
}

/// Named minimal: `{"create_table":"t","repo":"main"}` (repo always
/// written; skipped ids 2..4 leave a fixmap2). Recount: 1 + (1+12+2)
/// + (1+4+4) = 1 + 15 + 10 = 26 bytes.
const MINIMAL_NAMED: &[u8] = &[
    0x82, //
    0xac, b'c', b'r', b'e', b'a', b't', b'e', b'_', b't', b'a', b'b', b'l', b'e', 0xa1,
    b't', //
    0xa4, b'r', b'e', b'p', b'o', 0xa4, b'm', b'a', b'i', b'n',
];

/// Numeric minimal: `{0:"t", 1:"main"}` (ids 2,3,4 skipped).
/// Recount: 1 + (1+2) + (1+5) = 1 + 3 + 6 = 10 bytes.
const MINIMAL_NUMERIC: &[u8] = &[
    0x82, //
    0x00, 0xa1, b't', //
    0x01, 0xa4, b'm', b'a', b'i', b'n',
];

/// Named retention `{max_age_secs:3600, max_count:0}` (min_count
/// skipped). 3600 = 0x0E10 -> uint16 `cd 0e 10`; 0 -> `00`.
/// Recount: 1 + (1+12+3) + (1+9+1) = 1 + 16 + 11 = 28 bytes.
const RETENTION_NAMED: &[u8] = &[
    0x82, //
    0xac, b'm', b'a', b'x', b'_', b'a', b'g', b'e', b'_', b's', b'e', b'c', b's', 0xcd, 0x0e, 0x10,
    0xa9, b'm', b'a', b'x', b'_', b'c', b'o', b'u', b'n', b't', 0x00,
];

/// Numeric retention `{0:3600, 1:0}` (id 2 min_count skipped).
/// Recount: 1 + (1+3) + (1+1) = 7 bytes.
const RETENTION_NUMERIC: &[u8] = &[0x82, 0x00, 0xcd, 0x0e, 0x10, 0x01, 0x00];

/// Named full: fixmap5 over create_table/repo/if_not_exists/retention/
/// schema. Recount: header 1 + create_table pair 19 + repo pair 9 +
/// if_not_exists pair 15 + retention pair 38 (key 10 + RETENTION_NAMED
/// 28) + schema pair 51 (key 7 + array header 1 + rule 43) = 133
/// bytes. The embedded rule bytes are exactly the `SIMPLE_NAMED`
/// golden of `ddl_side/field_rule_tests.rs`.
const FULL_NAMED: &[u8] = &[
    0x85, // fixmap5: five written members
    // create_table: "users"
    0xac, b'c', b'r', b'e', b'a', b't', b'e', b'_', b't', b'a', b'b', b'l', b'e', //
    0xa5, b'u', b's', b'e', b'r', b's', //
    // repo: "hot"
    0xa4, b'r', b'e', b'p', b'o', //
    0xa3, b'h', b'o', b't', //
    // if_not_exists: true
    0xad, b'i', b'f', b'_', b'n', b'o', b't', b'_', b'e', b'x', b'i', b's', b't', b's',
    0xc3, //
    // retention: {max_age_secs:3600, max_count:0} (= RETENTION_NAMED)
    0xa9, b'r', b'e', b't', b'e', b'n', b't', b'i', b'o', b'n', //
    0x82, //
    0xac, b'm', b'a', b'x', b'_', b'a', b'g', b'e', b'_', b's', b'e', b'c', b's', 0xcd, 0x0e,
    0x10, // max_age_secs: 3600
    0xa9, b'm', b'a', b'x', b'_', b'c', b'o', b'u', b'n', b't', 0x00, // max_count: 0
    // schema: [rule] where rule = SIMPLE_NAMED (43 bytes)
    0xa6, b's', b'c', b'h', b'e', b'm', b'a', //
    0x91, // fixarray1
    0x84, // rule fixmap4
    0xa4, b'p', b'a', b't', b'h', 0x91, 0xa4, b'n', b'a', b'm', b'e', // path: ["name"]
    0xa4, b't', b'y', b'p', b'e', 0xa6, b's', b't', b'r', b'i', b'n', b'g', // type: "string"
    0xa8, b'r', b'e', b'q', b'u', b'i', b'r', b'e', b'd', 0xc3, // required: true
    0xa7, b'm', b'i', b'n', b'_', b'l', b'e', b'n', 0x02, // min_len: 2
];

/// Numeric full: fixmap5 `{0:"users", 1:"hot", 2:true, 3:retention,
/// 4:[rule]}`. Recount: header 1 + fields 7 + 5 + 2 + 8 (id3 +
/// RETENTION_NUMERIC 7) + 22 (id4 + array header 1 + rule 20) = 45
/// bytes. The embedded rule bytes are exactly the `SIMPLE_NUMERIC`
/// golden of `ddl_side/field_rule_tests.rs`.
const FULL_NUMERIC: &[u8] = &[
    0x85, // fixmap5: five written members
    0x00, 0xa5, b'u', b's', b'e', b'r', b's', // 0: "users"
    0x01, 0xa3, b'h', b'o', b't', // 1: "hot"
    0x02, 0xc3, // 2: true
    // 3: retention {0:3600, 1:0} (= RETENTION_NUMERIC)
    0x03, 0x82, 0x00, 0xcd, 0x0e, 0x10, 0x01, 0x00, //
    // 4: [rule] where rule = SIMPLE_NUMERIC (20 bytes)
    0x04, 0x91, // id4, fixarray1
    0x84, // rule fixmap4
    0x00, 0x91, 0xa4, b'n', b'a', b'm', b'e', // 0: path ["name"]
    0x01, 0xa6, b's', b't', b'r', b'i', b'n', b'g', // 1: type "string"
    0x03, 0xc3, // 3: required true
    0x0a, 0x02, // 10: min_len 2
];

#[test]
fn create_table_op_minimal_has_exact_numeric_and_named_bytes() {
    let value = minimal();
    assert_eq!(wire_encode(&value).unwrap(), MINIMAL_NUMERIC);
    assert_eq!(MINIMAL_NUMERIC.len(), 10);
    assert_eq!(rmp_serde::to_vec_named(&value).unwrap(), MINIMAL_NAMED);
    assert_eq!(MINIMAL_NAMED.len(), 26);
    assert_eq!(
        wire_decode::<CreateTableOp>(MINIMAL_NUMERIC).unwrap(),
        value
    );
    assert_eq!(
        rmp_serde::from_slice::<CreateTableOp>(MINIMAL_NAMED).unwrap(),
        value
    );
    assert!(!is_wire_mode());
}

#[test]
fn create_table_op_full_has_exact_numeric_and_named_bytes() {
    let value = full();
    assert_eq!(wire_encode(&value).unwrap(), FULL_NUMERIC);
    assert_eq!(FULL_NUMERIC.len(), 45);
    assert_eq!(rmp_serde::to_vec_named(&value).unwrap(), FULL_NAMED);
    assert_eq!(FULL_NAMED.len(), 133);
    // Sub-frame twins: the retention and the single schema rule encode
    // exactly the pinned fragments in both modes (rule named bytes are
    // the field_rule_tests SIMPLE_NAMED golden, 43 bytes).
    let rule = value.schema.as_ref().unwrap()[0].clone();
    let retention = value.retention.as_ref().unwrap();
    assert_eq!(wire_encode(&rule).unwrap().len(), 20);
    assert_eq!(rmp_serde::to_vec_named(&rule).unwrap().len(), 43);
    assert_eq!(wire_encode(&retention).unwrap(), RETENTION_NUMERIC);
    assert_eq!(
        rmp_serde::to_vec_named(&retention).unwrap(),
        RETENTION_NAMED
    );
    assert_eq!(wire_decode::<CreateTableOp>(FULL_NUMERIC).unwrap(), value);
    assert_eq!(
        rmp_serde::from_slice::<CreateTableOp>(FULL_NAMED).unwrap(),
        value
    );
    assert!(!is_wire_mode());
}

#[test]
fn create_table_op_rejects_unknown_member_and_positional_payload() {
    // Named `deny_unknown_fields`: fixmap3 with the two valid members
    // plus an extra undeclared key "bogus" must be refused.
    let unknown = [
        0x83, 0xac, b'c', b'r', b'e', b'a', b't', b'e', b'_', b't', b'a', b'b', b'l', b'e', 0xa1,
        b't', 0xa4, b'r', b'e', b'p', b'o', 0xa4, b'm', b'a', b'i', b'n', 0xa5, b'b', b'o', b'g',
        b'u', b's', 0xc2,
    ];
    assert!(rmp_serde::from_slice::<CreateTableOp>(&unknown).is_err());
    // Numeric unknown identifier: id 5 is not a declared member.
    let error = wire_decode::<CreateTableOp>(&[0x82, 0x00, 0xa1, b't', 0x05, 0xc0]).unwrap_err();
    assert!(
        typed_error_contract::matches(&error, Expected::Decode),
        "{error:?}"
    );
    assert!(
        format!("{error:?}")
            .contains("invalid value: integer `5`, expected field index 0 <= i < 5"),
        "{error:?}"
    );
    // Top-level positional array where an id-keyed struct map is
    // expected.
    let error = wire_decode::<CreateTableOp>(&[0x92, 0xa1, b't', 0xa4, b'm', b'a', b'i', b'n'])
        .unwrap_err();
    assert!(
        matches!(error, StrictIdsError::PositionalStruct),
        "{error:?}"
    );
    assert!(!is_wire_mode());
}
