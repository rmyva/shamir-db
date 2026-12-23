//! Standalone exact-byte oracles for `ConstraintsDto` (a plain serde struct
//! with `deny_unknown_fields`). Numeric goldens use `wire_encode`'s
//! declaration-order ids; named metadata/literal goldens use the string-key form,
//! checked against a same-attrs twin (`ConstraintsDtoTwin`). Nested reference
//! fields (`compare` and `foreign_key`) remain numeric-only.
//!
//! Field ids / keys (declaration order, verified against `schema_ops.rs`):
//! required=0, nullable=1, unsigned=2, min=3, max=4, len=5, max_len=6,
//! min_len=7, one_of=8, default=9, array_of=10, scalar=11, format=12,
//! compare=13, foreign_key=14, unique=15, auto_now=16, auto_now_add=17.
//! The map header carries the WRITTEN entry count (serde skips shrink it),
//! so the default is an empty fixmap and only the all-members case reaches
//! the map16 header `de 00 12`. `FkAction::NoAction` (id 0) is skipped on
//! the wire; `FkAction::Restrict` encodes as unit index 1.

use crate::admin::{CompareDto, ConstraintsDto, FkAction, ForeignKeyDto, NumDto};
use crate::filter::FilterValue;
use crate::ops::write::DVal;
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use serde::Serialize;
use shamir_types::mpack;

fn id_path(value: u64) -> crate::read::IdPath {
    crate::read::IdPath::new(vec![field_id(value)]).unwrap()
}

fn field_id(value: u64) -> crate::read::FieldId {
    crate::read::FieldId::new(value).unwrap()
}

fn twin_is_false(value: &bool) -> bool {
    !*value
}

/// Named-mode twin: same field names, declaration order and serde skip
/// attributes as `ConstraintsDto`, for metadata/literal-only named goldens.
#[derive(Serialize)]
struct ConstraintsDtoTwin {
    #[serde(skip_serializing_if = "Option::is_none")]
    required: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    nullable: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unsigned: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    min: Option<NumDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max: Option<NumDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    len: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_len: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    min_len: Option<u64>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "crate::ops::write::operand::serialize_literal_dvals",
        deserialize_with = "crate::ops::write::operand::deserialize_literal_dvals"
    )]
    one_of: Option<Vec<DVal>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    default: Option<FilterValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    array_of: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scalar: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    compare: Option<CompareDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    foreign_key: Option<ForeignKeyDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unique: Option<bool>,
    #[serde(skip_serializing_if = "twin_is_false")]
    auto_now: bool,
    #[serde(skip_serializing_if = "twin_is_false")]
    auto_now_add: bool,
}

impl From<&ConstraintsDto> for ConstraintsDtoTwin {
    fn from(value: &ConstraintsDto) -> Self {
        ConstraintsDtoTwin {
            required: value.required,
            nullable: value.nullable,
            unsigned: value.unsigned,
            min: value.min.clone(),
            max: value.max.clone(),
            len: value.len,
            max_len: value.max_len,
            min_len: value.min_len,
            one_of: value.one_of.clone(),
            default: value.default.clone(),
            array_of: value.array_of.clone(),
            scalar: value.scalar.clone(),
            format: value.format.clone(),
            compare: value.compare.clone(),
            foreign_key: value.foreign_key.clone(),
            unique: value.unique,
            auto_now: value.auto_now,
            auto_now_add: value.auto_now_add,
        }
    }
}

fn constraints_with(mut apply: impl FnMut(&mut ConstraintsDto)) -> ConstraintsDto {
    let mut value = ConstraintsDto::default();
    apply(&mut value);
    value
}

/// Default: every member skipped — serde writes the DYNAMIC entry count, so
/// the wire form is an empty fixmap. 1 byte (named form identical).
const DEFAULT_NUMERIC: &[u8] = &[0x80];
/// Default named form: an empty fixmap. 1 byte.
const DEFAULT_NAMED: &[u8] = &[0x80];

/// `{required: true}` — 3 bytes; recount: fixmap1 header + [00 + c3 = 2].
const REQUIRED_NUMERIC: &[u8] = &[0x81, 0x00, 0xc3];
/// Named: `{"required": true}` — 11 bytes; recount: fixmap1 header
/// + [a8"required" = 9] + [c3 = 1].
const REQUIRED_NAMED: &[u8] = &[
    0x81, 0xa8, b'r', b'e', b'q', b'u', b'i', b'r', b'e', b'd', 0xc3,
];

fn foreign_key() -> ForeignKeyDto {
    ForeignKeyDto {
        ref_table: "t".to_string(),
        ref_field: id_path(3),
        on_delete: FkAction::Restrict,
        on_update: FkAction::NoAction,
    }
}

/// Fully populated: every member `Some` / `true` (on_delete Restrict so the
/// foreign-key member appears; on_update NoAction stays skipped).
/// 70 bytes; recount: map16 header (3)
/// + [00+c3=2][01+c2=2][02+c3=2][03+81 00 05=4][04+81 00 09=4][05+03=2]
/// + [06+07=2][07+01=2][08+92 01 a1"x"=5][09+81 02 2a=4][0a+a3"int"=5]
/// + [0b+a1"s"=3][0c+a4"uuid"=6][0d+82 00 91 02 01 a1">"=8]
/// + [0e+83 00 a1"t" 01 91 03 02 01=10][0f+c3=2][10+c3=2][11+c3=2].
const FULL_NUMERIC: &[u8] = &[
    0xde, 0x00, 0x12, //
    0x00, 0xc3, // required: true
    0x01, 0xc2, // nullable: false
    0x02, 0xc3, // unsigned: true
    0x03, 0x81, 0x00, 0x05, // min: NumDto::Int(5) = {0:5}
    0x04, 0x81, 0x00, 0x09, // max: NumDto::Int(9) = {0:9}
    0x05, 0x03, // len: 3
    0x06, 0x07, // max_len: 7
    0x07, 0x01, // min_len: 1
    0x08, 0x92, 0x01, 0xa1, b'x', // one_of: [Int(1), "x"]
    0x09, 0x81, 0x02, 0x2a, // default: FilterValue::Int(42) = {2:42}
    0x0a, 0xa3, b'i', b'n', b't', // array_of: "int"
    0x0b, 0xa1, b's', // scalar: "s"
    0x0c, 0xa4, b'u', b'u', b'i', b'd', // format: "uuid"
    0x0d, 0x82, 0x00, 0x91, 0x02, 0x01, 0xa1, b'>', // compare other field id 2
    0x0e, 0x83, 0x00, 0xa1, b't', 0x01, 0x91, 0x03, 0x02,
    0x01, // foreign_key (one-segment ref path)
    0x0f, 0xc3, // unique: true
    0x10, 0xc3, // auto_now: true
    0x11, 0xc3, // auto_now_add: true
];

fn full_constraints() -> ConstraintsDto {
    constraints_with(|value| {
        value.required = Some(true);
        value.nullable = Some(false);
        value.unsigned = Some(true);
        value.min = Some(NumDto::Int(5));
        value.max = Some(NumDto::Int(9));
        value.len = Some(3);
        value.max_len = Some(7);
        value.min_len = Some(1);
        value.one_of = Some(vec![DVal::Int(1), DVal::String("x".to_owned())]);
        value.default = Some(FilterValue::Int(42));
        value.array_of = Some("int".to_string());
        value.scalar = Some("s".to_string());
        value.format = Some("uuid".to_string());
        let other = id_path(2);
        value.compare = Some(CompareDto {
            other,
            op: ">".to_string(),
        });
        value.foreign_key = Some(foreign_key());
        value.unique = Some(true);
        value.auto_now = true;
        value.auto_now_add = true;
    })
}

/// One hand-written numeric golden per member, each alone (fixmap1 header +
/// [id + value]). Recounts are the bracket sums below.
fn single_member_cases() -> Vec<(ConstraintsDto, &'static [u8])> {
    vec![
        // 0 required: 1 + 2 = 3 bytes.
        (
            constraints_with(|v| v.required = Some(true)),
            &[0x81, 0x00, 0xc3],
        ),
        // 1 nullable: 1 + 2 = 3 bytes.
        (
            constraints_with(|v| v.nullable = Some(false)),
            &[0x81, 0x01, 0xc2],
        ),
        // 2 unsigned: 1 + 2 = 3 bytes.
        (
            constraints_with(|v| v.unsigned = Some(true)),
            &[0x81, 0x02, 0xc3],
        ),
        // 3 min: 1 + [03 + 81 00 05] = 5 bytes.
        (
            constraints_with(|v| v.min = Some(NumDto::Int(5))),
            &[0x81, 0x03, 0x81, 0x00, 0x05],
        ),
        // 4 max: 1 + [04 + 81 00 09] = 5 bytes.
        (
            constraints_with(|v| v.max = Some(NumDto::Int(9))),
            &[0x81, 0x04, 0x81, 0x00, 0x09],
        ),
        // 5 len: 1 + 2 = 3 bytes.
        (constraints_with(|v| v.len = Some(3)), &[0x81, 0x05, 0x03]),
        // 6 max_len: 1 + 2 = 3 bytes.
        (
            constraints_with(|v| v.max_len = Some(7)),
            &[0x81, 0x06, 0x07],
        ),
        // 7 min_len: 1 + 2 = 3 bytes.
        (
            constraints_with(|v| v.min_len = Some(1)),
            &[0x81, 0x07, 0x01],
        ),
        // 8 one_of: 1 + [08 + 91 c0] = 4 bytes.
        (
            constraints_with(|v| v.one_of = Some(vec![DVal::Null])),
            &[0x81, 0x08, 0x91, 0xc0],
        ),
        // 9 default: 1 + [09 + 81 02 2a] = 5 bytes.
        (
            constraints_with(|v| v.default = Some(FilterValue::Int(42))),
            &[0x81, 0x09, 0x81, 0x02, 0x2a],
        ),
        // 10 array_of: 1 + [0a + a3"int"] = 6 bytes.
        (
            constraints_with(|v| v.array_of = Some("int".to_string())),
            &[0x81, 0x0a, 0xa3, b'i', b'n', b't'],
        ),
        // 11 scalar: 1 + [0b + a1"s"] = 4 bytes.
        (
            constraints_with(|v| v.scalar = Some("s".to_string())),
            &[0x81, 0x0b, 0xa1, b's'],
        ),
        // 12 format: 1 + [0c + a4"uuid"] = 7 bytes.
        (
            constraints_with(|v| v.format = Some("uuid".to_string())),
            &[0x81, 0x0c, 0xa4, b'u', b'u', b'i', b'd'],
        ),
        // 13 compare: 1 + [0d + 82 00 91 01 01 a1">"] = 9 bytes.
        (
            constraints_with(|v| {
                v.compare = Some(CompareDto {
                    other: id_path(2),
                    op: ">".to_string(),
                })
            }),
            &[0x81, 0x0d, 0x82, 0x00, 0x91, 0x02, 0x01, 0xa1, b'>'],
        ),
        // 14 foreign_key: 1 + [0e + 83 00 a1"t" 01 91 03 02 01] = 11 bytes
        // (on_delete Restrict = index 1; on_update NoAction skipped).
        (
            constraints_with(|v| v.foreign_key = Some(foreign_key())),
            &[
                0x81, 0x0e, 0x83, 0x00, 0xa1, b't', 0x01, 0x91, 0x03, 0x02, 0x01,
            ],
        ),
        // 15 unique: 1 + 2 = 3 bytes.
        (
            constraints_with(|v| v.unique = Some(true)),
            &[0x81, 0x0f, 0xc3],
        ),
        // 16 auto_now: 1 + 2 = 3 bytes.
        (constraints_with(|v| v.auto_now = true), &[0x81, 0x10, 0xc3]),
        // 17 auto_now_add: 1 + 2 = 3 bytes.
        (
            constraints_with(|v| v.auto_now_add = true),
            &[0x81, 0x11, 0xc3],
        ),
    ]
}

#[test]
fn constraints_dto_has_exact_numeric_bytes() {
    assert_eq!(
        wire_encode(&ConstraintsDto::default()).unwrap(),
        DEFAULT_NUMERIC
    );
    assert_eq!(
        wire_decode::<ConstraintsDto>(DEFAULT_NUMERIC).unwrap(),
        ConstraintsDto::default()
    );
    let required = constraints_with(|v| v.required = Some(true));
    assert_eq!(wire_encode(&required).unwrap(), REQUIRED_NUMERIC);

    for (value, golden) in single_member_cases() {
        assert_eq!(wire_encode(&value).unwrap(), golden, "{value:?}");
        assert_eq!(wire_decode::<ConstraintsDto>(golden).unwrap(), value);
    }

    let full = full_constraints();
    assert_eq!(wire_encode(&full).unwrap(), FULL_NUMERIC);
    assert_eq!(wire_decode::<ConstraintsDto>(FULL_NUMERIC).unwrap(), full);
}

#[test]
fn constraints_dto_named_matches_twin_for_every_member_and_full() {
    assert_eq!(
        rmp_serde::to_vec_named(&ConstraintsDto::default()).unwrap(),
        DEFAULT_NAMED
    );
    let required = constraints_with(|v| v.required = Some(true));
    let named = rmp_serde::to_vec_named(&required).unwrap();
    assert_eq!(named, REQUIRED_NAMED);
    assert_eq!(
        named,
        rmp_serde::to_vec_named(&ConstraintsDtoTwin::from(&required)).unwrap()
    );

    for (value, _) in single_member_cases() {
        if value.compare.is_some() || value.foreign_key.is_some() || value.one_of.is_some() {
            let legacy_named = if value.compare.is_some() {
                &[
                    0x81, 0xa7, b'c', b'o', b'm', b'p', b'a', b'r', b'e', 0x82, 0xa5, b'o', b't',
                    b'h', b'e', b'r', 0x91, 0xa1, b'x', 0xa2, b'o', b'p', 0xa1, b'>',
                ][..]
            } else if value.foreign_key.is_some() {
                &[
                    0x81, 0xaa, b'f', b'o', b'r', b'e', b'i', b'g', b'n', b'_', b'k', b'e', b'y',
                    0x83, 0xa9, b'r', b'e', b'f', b'_', b't', b'a', b'b', b'l', b'e', 0xa1, b't',
                    0xa9, b'r', b'e', b'f', b'_', b'f', b'i', b'e', b'l', b'd', 0xa1, b'c', 0xa9,
                    b'o', b'n', b'_', b'd', b'e', b'l', b'e', b't', b'e', 0x01,
                ][..]
            } else {
                &[0x81, 0xa6, b'o', b'n', b'e', b'_', b'o', b'f', 0x91, 0x01][..]
            };
            let error = wire_decode::<ConstraintsDto>(legacy_named)
                .expect_err("named constraint frame must be refused by the numeric decoder");
            assert!(
                matches!(error, StrictIdsError::InvalidIdentifier),
                "named constraint frame must be refused as an invalid identifier: {error:?}"
            );
            continue;
        }
        assert_eq!(
            rmp_serde::to_vec_named(&value).unwrap(),
            rmp_serde::to_vec_named(&ConstraintsDtoTwin::from(&value)).unwrap()
        );
        assert_eq!(
            rmp_serde::from_slice::<ConstraintsDto>(&rmp_serde::to_vec_named(&value).unwrap())
                .unwrap(),
            value
        );
    }

    let full = full_constraints();
    assert_eq!(wire_encode(&full).unwrap(), FULL_NUMERIC);
    let error = wire_decode::<ConstraintsDto>(REQUIRED_NAMED)
        .expect_err("named constraint frame must be refused by the numeric decoder");
    assert!(
        matches!(error, StrictIdsError::InvalidIdentifier),
        "named constraint frame must be refused as an invalid identifier: {error:?}"
    );
}

#[test]
fn one_of_numeric_dval_map_has_exact_bin_key_and_named_mode_refuses() {
    let field = crate::read::FieldId::new(300).unwrap();
    let mut document = shamir_types::types::common::TMap::default();
    document.insert(field, DVal::Int(42));
    let value = constraints_with(|constraints| {
        constraints.one_of = Some(vec![DVal::Int(1), DVal::Map(document.clone())]);
    });
    let bytes = wire_encode(&value).unwrap();
    let golden = [0x81, 0x08, 0x92, 0x01, 0x81, 0xc4, 0x02, 0x2c, 0x01, 0x2a];
    assert_eq!(bytes, golden);
    assert_eq!(wire_decode::<ConstraintsDto>(&golden).unwrap(), value);
    let named_values = rmp_serde::to_vec_named(&shamir_types::mpack!({"one_of": [1]})).unwrap();
    let error = wire_decode::<ConstraintsDto>(&named_values)
        .expect_err("named one_of frame must be refused by the numeric decoder");
    assert!(
        matches!(error, StrictIdsError::InvalidIdentifier),
        "named one_of frame must be refused as an invalid identifier: {error:?}"
    );
}

#[test]
fn one_of_numeric_decoder_rejects_nested_executable_and_reflective_values() {
    let field = crate::read::FieldId::new(300).unwrap();
    for extension in [
        rmpv::Value::Ext(1, vec![0x81, 0x00, 0xc0]),
        rmpv::Value::Ext(2, vec![0x92, 0x00, 0xcd, 0x01, 0x2c]),
    ] {
        let value = rmpv::Value::Map(vec![(
            rmpv::Value::Integer(8.into()),
            rmpv::Value::Array(vec![extension]),
        )]);
        let bytes = rmp_serde::to_vec(&value).unwrap();
        assert!(
            wire_decode::<ConstraintsDto>(&bytes).is_err(),
            "field {field:?}"
        );
    }
}

#[test]
fn constraints_dto_rejects_unknown_member_and_positional_payload() {
    // `deny_unknown_fields`: an unknown member id 18 is REFUSED on decode
    // (§A: all new DTOs are closed). One written entry -> fixmap1 header.
    let unknown = [0x81, 0x12, 0xc0];
    assert!(wire_decode::<ConstraintsDto>(&unknown).is_err());
    // Positional arrays are rejected by the strict-ids wrapper.
    let positional = [0x92, 0xc3, 0xc2];
    assert!(matches!(
        wire_decode::<ConstraintsDto>(&positional),
        Err(StrictIdsError::PositionalStruct)
    ));
}

#[test]
fn constraints_dto_rejects_duplicate_known_member() {
    // Duplicate known member (unique, id 15) — written twice with different
    // values; the serde derive refuses the second occurrence.
    let duplicate = [0x82, 0x0f, 0xc3, 0x0f, 0xc2];
    assert!(wire_decode::<ConstraintsDto>(&duplicate).is_err());
}
