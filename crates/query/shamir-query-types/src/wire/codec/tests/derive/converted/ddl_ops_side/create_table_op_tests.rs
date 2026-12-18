use crate::admin::{ConstraintsDto, CreateTableOp, FieldRuleDto, Retention};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode, StrictIdsError};

fn id_path(value: u64) -> crate::read::IdPath {
    crate::read::IdPath::new(vec![field_id(value)]).unwrap()
}

fn field_id(value: u64) -> crate::read::FieldId {
    crate::read::FieldId::new(value).unwrap()
}

fn minimal() -> CreateTableOp {
    CreateTableOp {
        create_table: "t".into(),
        repo: "main".into(),
        if_not_exists: false,
        retention: None,
        schema: None,
    }
}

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
            path: id_path(1),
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

const MINIMAL_NAMED: &[u8] = &[
    0x82, 0xac, b'c', b'r', b'e', b'a', b't', b'e', b'_', b't', b'a', b'b', b'l', b'e', 0xa1, b't',
    0xa4, b'r', b'e', b'p', b'o', 0xa4, b'm', b'a', b'i', b'n',
];
const MINIMAL_NUMERIC: &[u8] = &[0x82, 0x00, 0xa1, b't', 0x01, 0xa4, b'm', b'a', b'i', b'n'];
const RETENTION_NAMED: &[u8] = &[
    0x82, 0xac, b'm', b'a', b'x', b'_', b'a', b'g', b'e', b'_', b's', b'e', b'c', b's', 0xcd, 0x0e,
    0x10, 0xa9, b'm', b'a', b'x', b'_', b'c', b'o', b'u', b'n', b't', 0x00,
];
const RETENTION_NUMERIC: &[u8] = &[0x82, 0x00, 0xcd, 0x0e, 0x10, 0x01, 0x00];
const FULL_NAMED: &[u8] = &[
    0x85, 0xac, b'c', b'r', b'e', b'a', b't', b'e', b'_', b't', b'a', b'b', b'l', b'e', 0xa5, b'u',
    b's', b'e', b'r', b's', 0xa4, b'r', b'e', b'p', b'o', 0xa3, b'h', b'o', b't', 0xad, b'i', b'f',
    b'_', b'n', b'o', b't', b'_', b'e', b'x', b'i', b's', b't', b's', 0xc3, 0xa9, b'r', b'e', b't',
    b'e', b'n', b't', b'i', b'o', b'n', 0x82, 0xac, b'm', b'a', b'x', b'_', b'a', b'g', b'e', b'_',
    b's', b'e', b'c', b's', 0xcd, 0x0e, 0x10, 0xa9, b'm', b'a', b'x', b'_', b'c', b'o', b'u', b'n',
    b't', 0x00, 0xa6, b's', b'c', b'h', b'e', b'm', b'a', 0x91, 0x84, 0xa4, b'p', b'a', b't', b'h',
    0x91, 0x01, 0x01, 0xa6, b's', b't', b'r', b'i', b'n', b'g',
];
const FULL_NUMERIC: &[u8] = &[
    0x85, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0xa3, b'h', b'o', b't', 0x02, 0xc3, 0x03,
    0x82, 0x00, 0xcd, 0x0e, 0x10, 0x01, 0x00, 0x04, 0x91, 0x84, 0x00, 0x91, 0x01, 0x01, 0xa6, b's',
    b't', b'r', b'i', b'n', b'g', 0x03, 0xc3, 0x0a, 0x02,
];

#[test]
fn create_table_op_minimal_has_exact_numeric_bytes_and_named_refusal() {
    let value = minimal();
    assert_eq!(wire_encode(&value).unwrap(), MINIMAL_NUMERIC);
    assert!(matches!(
        wire_decode::<CreateTableOp>(MINIMAL_NAMED),
        Err(ref e) if typed_error_contract::matches(e, Expected::InvalidIdentifier)
    ));
    assert_eq!(
        wire_decode::<CreateTableOp>(MINIMAL_NUMERIC).unwrap(),
        value
    );
    assert!(!is_wire_mode());
}

#[test]
fn create_table_op_fully_populated_has_exact_numeric_bytes_and_named_refusal() {
    let value = full();
    assert_eq!(wire_encode(&value).unwrap(), FULL_NUMERIC);
    assert!(matches!(
        wire_decode::<CreateTableOp>(FULL_NAMED),
        Err(ref e) if typed_error_contract::matches(e, Expected::InvalidIdentifier)
    ));
    assert_eq!(wire_decode::<CreateTableOp>(FULL_NUMERIC).unwrap(), value);
    let retention = value.retention.as_ref().unwrap();
    assert_eq!(wire_encode(retention).unwrap(), RETENTION_NUMERIC);
    assert_eq!(rmp_serde::to_vec_named(retention).unwrap(), RETENTION_NAMED);
    assert!(!is_wire_mode());
}

#[test]
fn create_table_op_rejects_unknown_member_and_positional_payload() {
    let unknown = [
        0x83, 0xac, b'c', b'r', b'e', b'a', b't', b'e', b'_', b't', b'a', b'b', b'l', b'e', 0xa1,
        b't', 0xa4, b'r', b'e', b'p', b'o', 0xa4, b'm', b'a', b'i', b'n', 0xa5, b'b', b'o', b'g',
        b'u', b's', 0xc2,
    ];
    assert!(rmp_serde::from_slice::<CreateTableOp>(&unknown).is_err());
    let error = wire_decode::<CreateTableOp>(&[0x82, 0x00, 0xa1, b't', 0x05, 0xc0]).unwrap_err();
    assert!(
        typed_error_contract::matches(&error, Expected::Decode),
        "{error:?}"
    );
    assert!(format!("{error:?}")
        .contains("invalid value: integer `5`, expected field index 0 <= i < 5"));
    let error = wire_decode::<CreateTableOp>(&[0x92, 0xa1, b't', 0xa4, b'm', b'a', b'i', b'n'])
        .unwrap_err();
    assert!(
        matches!(error, StrictIdsError::PositionalStruct),
        "{error:?}"
    );
    assert!(!is_wire_mode());
}
