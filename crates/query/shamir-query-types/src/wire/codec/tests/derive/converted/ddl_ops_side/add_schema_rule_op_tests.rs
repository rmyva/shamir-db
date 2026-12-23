use crate::admin::{AddSchemaRuleOp, ConstraintsDto, FieldRuleDto};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

fn id_path(value: u64) -> crate::read::IdPath {
    crate::read::IdPath::new(vec![field_id(value)]).unwrap()
}

fn field_id(value: u64) -> crate::read::FieldId {
    crate::read::FieldId::new(value).unwrap()
}

fn value() -> AddSchemaRuleOp {
    AddSchemaRuleOp {
        add_schema_rule: "users".into(),
        repo: "main".into(),
        rule: FieldRuleDto {
            path: id_path(1),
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

const NAMED: &[u8] = &[
    0x83, 0xaf, b'a', b'd', b'd', b'_', b's', b'c', b'h', b'e', b'm', b'a', b'_', b'r', b'u', b'l',
    b'e', 0xa5, b'u', b's', b'e', b'r', b's', 0xa4, b'r', b'e', b'p', b'o', 0xa4, b'm', b'a', b'i',
    b'n', 0xa4, b'r', b'u', b'l', b'e', 0x84, 0xa4, b'p', b'a', b't', b'h', 0x91, 0xa4, b'n', b'a',
    b'm', b'e', 0xa4, b't', b'y', b'p', b'e', 0xa6, b's', b't', b'r', b'i', b'n', b'g', 0xa8, b'r',
    b'e', b'q', b'u', b'i', b'r', b'e', b'd', 0xc3, 0xa7, b'm', b'i', b'n', b'_', b'l', b'e', b'n',
    0x02,
];

const NUMERIC: &[u8] = &[
    0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x84,
    0x00, 0x91, 0x01, 0x01, 0xa6, b's', b't', b'r', b'i', b'n', b'g', 0x03, 0xc3, 0x0a, 0x02,
];

#[test]
fn add_schema_rule_exact_numeric_bytes_and_named_refusal() {
    let value = value();
    // The retired named frame (field-bearing legacy form) is refused by the
    // numeric wire decoder; no generic local named-serializer assumption.
    assert!(matches!(
        wire_decode::<AddSchemaRuleOp>(NAMED),
        Err(ref e) if typed_error_contract::matches(e, Expected::InvalidIdentifier)
    ));
    assert_eq!(wire_encode(&value).unwrap(), NUMERIC);
    assert_eq!(wire_decode::<AddSchemaRuleOp>(NUMERIC).unwrap(), value);
}

#[test]
fn add_schema_rule_rejects_unknown_and_positional_payloads() {
    let named_unknown = [
        0x84, 0xaf, b'a', b'd', b'd', b'_', b's', b'c', b'h', b'e', b'm', b'a', b'_', b'r', b'u',
        b'l', b'e', 0xa1, b't', 0xa4, b'r', b'e', b'p', b'o', 0xa4, b'm', b'a', b'i', b'n', 0xa4,
        b'r', b'u', b'l', b'e', 0x84, 0xa4, b'p', b'a', b't', b'h', 0x90, 0xa4, b't', b'y', b'p',
        b'e', 0xa6, b's', b't', b'r', b'i', b'n', b'g', 0xa5, b'b', b'o', b'g', b'u', b's', 0xc2,
    ];
    assert!(rmp_serde::from_slice::<AddSchemaRuleOp>(&named_unknown).is_err());
    let unknown_id = [
        0x83, 0x00, 0xa1, b't', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x85, 0x00, 0x91, 0x01,
        0x01, 0xa6, b's', b't', b'r', b'i', b'n', b'g', 0x03, 0xc3, 0x15, 0xc0, 0x0a, 0x02,
    ];
    let error = wire_decode::<AddSchemaRuleOp>(&unknown_id).unwrap_err();
    assert!(
        typed_error_contract::matches(&error, Expected::Decode),
        "{error:?}"
    );
    // The wire path of `FieldRuleDto` writes the 21 flat `FieldRuleWire`
    // members by declaration index (path=0, type=1, keyset_safe=2, required=3,
    // nullable=4, ..., min_len=10, ..., auto_now_add=20). This fixture
    // exercises only in-range members actually present (path=0, type=1,
    // required=3, min_len=10) plus the truly unknown member 21, one past
    // the declared field count; nothing in 0..=21 is silently accepted.
    assert!(format!("{error:?}")
        .contains("invalid value: integer `21`, expected field index 0 <= i < 21"));
    let error =
        wire_decode::<AddSchemaRuleOp>(&[0x93, 0xa1, b't', 0xa4, b'm', b'a', b'i', b'n', 0x80])
            .unwrap_err();
    assert!(
        matches!(error, StrictIdsError::PositionalStruct),
        "{error:?}"
    );
}
