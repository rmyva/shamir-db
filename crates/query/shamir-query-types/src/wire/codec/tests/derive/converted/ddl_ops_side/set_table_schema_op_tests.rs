use crate::admin::{ConstraintsDto, FieldRuleDto, SetTableSchemaOp};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode, StrictIdsError};

fn id_path(value: u64) -> crate::read::IdPath {
    crate::read::IdPath::new(vec![field_id(value)]).unwrap()
}

fn field_id(value: u64) -> crate::read::FieldId {
    crate::read::FieldId::new(value).unwrap()
}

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
            path: id_path(1),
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

const MINIMAL_NAMED: &[u8] = &[
    0x83, 0xb0, b's', b'e', b't', b'_', b't', b'a', b'b', b'l', b'e', b'_', b's', b'c', b'h', b'e',
    b'm', b'a', 0xa5, b'u', b's', b'e', b'r', b's', 0xa4, b'r', b'e', b'p', b'o', 0xa4, b'm', b'a',
    b'i', b'n', 0xa6, b's', b'c', b'h', b'e', b'm', b'a', 0x90,
];
const MINIMAL_NUMERIC: &[u8] = &[
    0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x90,
];
const FULL_NAMED: &[u8] = &[
    0x84, 0xb0, b's', b'e', b't', b'_', b't', b'a', b'b', b'l', b'e', b'_', b's', b'c', b'h', b'e',
    b'm', b'a', 0xa5, b'u', b's', b'e', b'r', b's', 0xa4, b'r', b'e', b'p', b'o', 0xa4, b'm', b'a',
    b'i', b'n', 0xa6, b's', b'c', b'h', b'e', b'm', b'a', 0x91, 0x84, 0xa4, b'p', b'a', b't', b'h',
    0x91, 0x01, 0xa6, b's', b't', b'r', b'i', b'n', b'g', 0xa8, b'r', b'e', b'q', b'u', b'i', b'r',
    b'e', b'd', 0xc3, 0xa7, b'm', b'i', b'n', b'_', b'l', b'e', b'n', 0x02, 0xb0, b'e', b'x', b'p',
    b'e', b'c', b't', b'e', b'd', b'_', b'v', b'e', b'r', b's', b'i', b'o', b'n', 0x03,
];
const FULL_NUMERIC: &[u8] = &[
    0x84, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x91,
    0x84, 0x00, 0x91, 0x01, 0x01, 0xa6, b's', b't', b'r', b'i', b'n', b'g', 0x03, 0xc3, 0x0a, 0x02,
    0x03, 0x03,
];

#[test]
fn set_table_schema_minimal_has_exact_named_and_numeric_bytes() {
    let value = minimal();
    assert_eq!(wire_encode(&value).unwrap(), MINIMAL_NUMERIC);
    assert!(matches!(
        wire_decode::<SetTableSchemaOp>(MINIMAL_NAMED),
        Err(ref e) if typed_error_contract::matches(e, Expected::InvalidIdentifier)
    ));
    assert_eq!(
        wire_decode::<SetTableSchemaOp>(MINIMAL_NUMERIC).unwrap(),
        value
    );
    assert!(!is_wire_mode());
}

#[test]
fn set_table_schema_fully_populated_has_exact_named_and_numeric_bytes() {
    let value = full();
    assert_eq!(wire_encode(&value).unwrap(), FULL_NUMERIC);
    assert!(matches!(
        wire_decode::<SetTableSchemaOp>(FULL_NAMED),
        Err(ref e) if typed_error_contract::matches(e, Expected::InvalidIdentifier)
    ));
    assert_eq!(
        wire_decode::<SetTableSchemaOp>(FULL_NUMERIC).unwrap(),
        value
    );
    assert!(!is_wire_mode());
}

#[test]
fn set_table_schema_rejects_unknown_member_and_positional_payload() {
    let named_unknown = [
        0x84, 0xb0, b's', b'e', b't', b'_', b't', b'a', b'b', b'l', b'e', b'_', b's', b'c', b'h',
        b'e', b'm', b'a', 0xa1, b't', 0xa4, b'r', b'e', b'p', b'o', 0xa4, b'm', b'a', b'i', b'n',
        0xa6, b's', b'c', b'h', b'e', b'm', b'a', 0x90, 0xa5, b'b', b'o', b'g', b'u', b's', 0xc2,
    ];
    assert!(rmp_serde::from_slice::<SetTableSchemaOp>(&named_unknown).is_err());
    let unknown_id = [
        0x84, 0x00, 0xa1, b't', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x90, 0x04, 0xc0,
    ];
    let error = wire_decode::<SetTableSchemaOp>(&unknown_id).unwrap_err();
    assert!(
        typed_error_contract::matches(&error, Expected::Decode),
        "{error:?}"
    );
    assert!(format!("{error:?}")
        .contains("invalid value: integer `4`, expected field index 0 <= i < 4"));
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
