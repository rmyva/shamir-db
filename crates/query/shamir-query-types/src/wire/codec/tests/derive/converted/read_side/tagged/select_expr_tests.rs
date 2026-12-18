use crate::read::{FieldId, FieldTarget, IdPath, SelectExpr, SelectExprValue};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

fn field(path: &[u64]) -> SelectExpr {
    SelectExpr::Field {
        path: FieldTarget::Source(
            IdPath::new(path.iter().map(|id| FieldId::new(*id).unwrap()).collect()).unwrap(),
        ),
    }
}

#[test]
fn select_expr_supported_variants_have_exact_numeric_bytes() {
    let cases = [
        (
            SelectExpr::Add {
                left: Box::new(field(&[17])),
                right: Box::new(field(&[18])),
            },
            vec![
                0x81, 0x00, 0x82, 0x00, 0x81, 0x04, 0x81, 0x00, 0x91, 0x11, 0x01, 0x81, 0x04, 0x81,
                0x00, 0x91, 0x12,
            ],
        ),
        (
            SelectExpr::Sub {
                left: Box::new(field(&[17])),
                right: Box::new(field(&[18])),
            },
            vec![
                0x81, 0x01, 0x82, 0x00, 0x81, 0x04, 0x81, 0x00, 0x91, 0x11, 0x01, 0x81, 0x04, 0x81,
                0x00, 0x91, 0x12,
            ],
        ),
        (
            SelectExpr::Mul {
                left: Box::new(field(&[17])),
                right: Box::new(field(&[18])),
            },
            vec![
                0x81, 0x02, 0x82, 0x00, 0x81, 0x04, 0x81, 0x00, 0x91, 0x11, 0x01, 0x81, 0x04, 0x81,
                0x00, 0x91, 0x12,
            ],
        ),
        (
            SelectExpr::Div {
                left: Box::new(field(&[17])),
                right: Box::new(field(&[18])),
            },
            vec![
                0x81, 0x03, 0x82, 0x00, 0x81, 0x04, 0x81, 0x00, 0x91, 0x11, 0x01, 0x81, 0x04, 0x81,
                0x00, 0x91, 0x12,
            ],
        ),
        (field(&[17]), vec![0x81, 0x04, 0x81, 0x00, 0x91, 0x11]),
    ];

    for (value, numeric) in cases {
        assert!(
            rmp_serde::to_vec_named(&value).is_err(),
            "SelectExpr named output must be refused"
        );
        assert_eq!(wire_encode(&value).unwrap(), numeric);
        assert_eq!(wire_decode::<SelectExpr>(&numeric).unwrap(), value);
    }

    let literal_cases = [
        (
            SelectExpr::Literal {
                value: SelectExprValue::Null,
            },
            vec![0x81, 0x05, 0x81, 0x00, 0x00],
        ),
        (
            SelectExpr::Literal {
                value: SelectExprValue::Bool(true),
            },
            vec![0x81, 0x05, 0x81, 0x00, 0x81, 0x01, 0xc3],
        ),
        (
            SelectExpr::Literal {
                value: SelectExprValue::Int(5),
            },
            vec![0x81, 0x05, 0x81, 0x00, 0x81, 0x02, 0x05],
        ),
        (
            SelectExpr::Literal {
                value: SelectExprValue::Float(1.5),
            },
            vec![
                0x81, 0x05, 0x81, 0x00, 0x81, 0x03, 0xcb, 0x3f, 0xf8, 0x00, 0x00, 0x00, 0x00, 0x00,
                0x00,
            ],
        ),
        (
            SelectExpr::Literal {
                value: SelectExprValue::String("x".into()),
            },
            vec![0x81, 0x05, 0x81, 0x00, 0x81, 0x04, 0xa1, b'x'],
        ),
    ];
    for (value, numeric) in literal_cases {
        assert!(
            rmp_serde::to_vec_named(&value).is_err(),
            "SelectExpr named output must be refused"
        );
        assert_eq!(wire_encode(&value).unwrap(), numeric);
        assert_eq!(wire_decode::<SelectExpr>(&numeric).unwrap(), value);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Expected {
    InvalidIdentifier,
    Decode,
}

fn assert_error(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<SelectExpr>(bytes).expect_err("invalid bytes unexpectedly decoded");
    let matches = matches!(
        (&error, expected),
        (
            StrictIdsError::InvalidIdentifier,
            Expected::InvalidIdentifier
        ) | (StrictIdsError::Decode(_), Expected::Decode)
    );
    assert!(
        matches,
        "{bytes:02x?} gave {error:?}, expected {expected:?}"
    );
}

#[test]
fn select_expr_requires_unsigned_numeric_ids_and_well_formed_single_entry_payloads() {
    // `SelectExpr` decodes through `deserialize_any` + a map-only visitor:
    // nil, arrays and scalars miss `visit_map` (invalid-type) and land in the
    // generic Decode class, like the empty map's custom error.
    assert_error(&[0x80], Expected::Decode);
    assert_error(&[0xc0], Expected::Decode);
    assert_error(&[0x90], Expected::Decode);
    assert_error(&[0x00], Expected::Decode);

    // Signed zero and a string key are not accepted variant identifiers.
    assert_error(&[0x81, 0xd0, 0x00, 0xc0], Expected::InvalidIdentifier);
    assert_error(&[0x81, 0xa1, b'x', 0xc0], Expected::InvalidIdentifier);
    // Variant id 6 is outside SelectExpr's source ids 0..5.
    assert_error(&[0x81, 0x06, 0xc0], Expected::Decode);

    // Duplicate and distinct trailing map entries both fail the visitor's
    // exactly-one-entry check, which is a custom error -> Decode class (the
    // `MultipleEntries` variant is reserved for the EXTERNAL_ENUM_* message,
    // which this hand-written visitor never emits).
    assert_error(
        &[
            0x82, 0x04, 0x81, 0x00, 0x91, 0x11, 0x04, 0x81, 0x00, 0x91, 0x12,
        ],
        Expected::Decode,
    );
    assert_error(
        &[0x82, 0x04, 0x81, 0x00, 0x91, 0x11, 0x05, 0x81, 0x00, 0xc0],
        Expected::Decode,
    );

    // A valid numeric Field key with an invalid value shape fails its FieldTarget payload decode.
    assert_error(&[0x81, 0x04, 0x81, 0x00, 0xc0], Expected::Decode);
    // Field payload keys must be exactly path id 0; id 1 is an unknown payload field.
    assert_error(&[0x81, 0x04, 0x81, 0x01, 0x90], Expected::Decode);
    assert!(matches!(
        wire_decode::<SelectExpr>(&[0x81, 0x04, 0x91, 0x90]),
        Err(StrictIdsError::PositionalStruct)
    ));

    let named_field = [
        0x82, 0xa2, b'o', b'p', 0xa5, b'f', b'i', b'e', b'l', b'd', 0xa4, b'p', b'a', b't', b'h',
        0x91, 0x11,
    ];
    assert!(
        wire_decode::<SelectExpr>(&named_field).is_err(),
        "SelectExpr named decode must be refused"
    );
}

#[test]
fn select_expr_rejects_malformed_arithmetic_and_literal_payloads() {
    // Add requires both left and right payload fields.
    assert_error(&[0x81, 0x00, 0x81, 0x00, 0xc0], Expected::Decode);
    // Literal requires a correctly shaped value field; an empty payload map is malformed.
    assert_error(&[0x81, 0x05, 0x80], Expected::Decode);
}
