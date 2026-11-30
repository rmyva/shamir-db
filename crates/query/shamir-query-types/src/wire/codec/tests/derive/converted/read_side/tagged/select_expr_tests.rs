use crate::read::SelectExpr;
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum SelectExprTwin {
    Add {
        left: Box<SelectExprTwin>,
        right: Box<SelectExprTwin>,
    },
    Sub {
        left: Box<SelectExprTwin>,
        right: Box<SelectExprTwin>,
    },
    Mul {
        left: Box<SelectExprTwin>,
        right: Box<SelectExprTwin>,
    },
    Div {
        left: Box<SelectExprTwin>,
        right: Box<SelectExprTwin>,
    },
    Field {
        path: Vec<String>,
    },
    Literal {
        value: SelectExprValueTwin,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
enum SelectExprValueTwin {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
}

fn field(path: &[&str]) -> SelectExpr {
    SelectExpr::Field {
        path: path.iter().map(|part| (*part).to_string()).collect(),
    }
}

fn field_twin(path: &[&str]) -> SelectExprTwin {
    SelectExprTwin::Field {
        path: path.iter().map(|part| (*part).to_string()).collect(),
    }
}

#[test]
fn select_expr_supported_variants_have_exact_numeric_and_named_bytes() {
    let cases = [
        (
            SelectExpr::Add {
                left: Box::new(field(&["x"])),
                right: Box::new(field(&["y"])),
            },
            SelectExprTwin::Add {
                left: Box::new(field_twin(&["x"])),
                right: Box::new(field_twin(&["y"])),
            },
            vec![
                0x81, 0x00, 0x82, 0x00, 0x81, 0x04, 0x81, 0x00, 0x91, 0xa1, b'x', 0x01, 0x81, 0x04,
                0x81, 0x00, 0x91, 0xa1, b'y',
            ],
        ),
        (
            SelectExpr::Sub {
                left: Box::new(field(&["x"])),
                right: Box::new(field(&["y"])),
            },
            SelectExprTwin::Sub {
                left: Box::new(field_twin(&["x"])),
                right: Box::new(field_twin(&["y"])),
            },
            vec![
                0x81, 0x01, 0x82, 0x00, 0x81, 0x04, 0x81, 0x00, 0x91, 0xa1, b'x', 0x01, 0x81, 0x04,
                0x81, 0x00, 0x91, 0xa1, b'y',
            ],
        ),
        (
            SelectExpr::Mul {
                left: Box::new(field(&["x"])),
                right: Box::new(field(&["y"])),
            },
            SelectExprTwin::Mul {
                left: Box::new(field_twin(&["x"])),
                right: Box::new(field_twin(&["y"])),
            },
            vec![
                0x81, 0x02, 0x82, 0x00, 0x81, 0x04, 0x81, 0x00, 0x91, 0xa1, b'x', 0x01, 0x81, 0x04,
                0x81, 0x00, 0x91, 0xa1, b'y',
            ],
        ),
        (
            SelectExpr::Div {
                left: Box::new(field(&["x"])),
                right: Box::new(field(&["y"])),
            },
            SelectExprTwin::Div {
                left: Box::new(field_twin(&["x"])),
                right: Box::new(field_twin(&["y"])),
            },
            vec![
                0x81, 0x03, 0x82, 0x00, 0x81, 0x04, 0x81, 0x00, 0x91, 0xa1, b'x', 0x01, 0x81, 0x04,
                0x81, 0x00, 0x91, 0xa1, b'y',
            ],
        ),
        (
            field(&["x"]),
            field_twin(&["x"]),
            vec![0x81, 0x04, 0x81, 0x00, 0x91, 0xa1, b'x'],
        ),
    ];

    for (value, twin, numeric) in cases {
        let named = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
        assert_eq!(rmp_serde::from_slice::<SelectExpr>(&named).unwrap(), value);
        assert_eq!(wire_encode(&value).unwrap(), numeric);
        assert_eq!(wire_decode::<SelectExpr>(&numeric).unwrap(), value);
    }

    // Literal named bytes for Field { path: ["x"] }.
    assert_eq!(
        rmp_serde::to_vec_named(&field(&["x"])).unwrap(),
        [
            0x82, 0xa2, b'o', b'p', 0xa5, b'f', b'i', b'e', b'l', b'd', 0xa4, b'p', b'a', b't',
            b'h', 0x91, 0xa1, b'x'
        ]
    );

    let literal_cases = [
        (
            SelectExpr::Literal {
                value: crate::read::SelectExprValue::Null,
            },
            SelectExprTwin::Literal {
                value: SelectExprValueTwin::Null,
            },
            vec![0x81, 0x05, 0x81, 0x00, 0x00],
            vec![
                0x82, 0xa2, b'o', b'p', 0xa7, b'l', b'i', b't', b'e', b'r', b'a', b'l', 0xa5, b'v',
                b'a', b'l', b'u', b'e', 0xc0,
            ],
        ),
        (
            SelectExpr::Literal {
                value: crate::read::SelectExprValue::Bool(true),
            },
            SelectExprTwin::Literal {
                value: SelectExprValueTwin::Bool(true),
            },
            vec![0x81, 0x05, 0x81, 0x00, 0x81, 0x01, 0xc3],
            vec![
                0x82, 0xa2, b'o', b'p', 0xa7, b'l', b'i', b't', b'e', b'r', b'a', b'l', 0xa5, b'v',
                b'a', b'l', b'u', b'e', 0xc3,
            ],
        ),
        (
            SelectExpr::Literal {
                value: crate::read::SelectExprValue::Int(5),
            },
            SelectExprTwin::Literal {
                value: SelectExprValueTwin::Int(5),
            },
            vec![0x81, 0x05, 0x81, 0x00, 0x81, 0x02, 0x05],
            vec![
                0x82, 0xa2, b'o', b'p', 0xa7, b'l', b'i', b't', b'e', b'r', b'a', b'l', 0xa5, b'v',
                b'a', b'l', b'u', b'e', 0x05,
            ],
        ),
        // The named value bytes use an f64 representation, so untagged decoding selects Float, not Int.
        (
            SelectExpr::Literal {
                value: crate::read::SelectExprValue::Float(1.5),
            },
            SelectExprTwin::Literal {
                value: SelectExprValueTwin::Float(1.5),
            },
            vec![
                0x81, 0x05, 0x81, 0x00, 0x81, 0x03, 0xcb, 0x3f, 0xf8, 0x00, 0x00, 0x00, 0x00, 0x00,
                0x00,
            ],
            vec![
                0x82, 0xa2, b'o', b'p', 0xa7, b'l', b'i', b't', b'e', b'r', b'a', b'l', 0xa5, b'v',
                b'a', b'l', b'u', b'e', 0xcb, 0x3f, 0xf8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            ],
        ),
        (
            SelectExpr::Literal {
                value: crate::read::SelectExprValue::String("x".into()),
            },
            SelectExprTwin::Literal {
                value: SelectExprValueTwin::String("x".into()),
            },
            vec![0x81, 0x05, 0x81, 0x00, 0x81, 0x04, 0xa1, b'x'],
            vec![
                0x82, 0xa2, b'o', b'p', 0xa7, b'l', b'i', b't', b'e', b'r', b'a', b'l', 0xa5, b'v',
                b'a', b'l', b'u', b'e', 0xa1, b'x',
            ],
        ),
    ];
    for (value, twin, numeric, named_golden) in literal_cases {
        let named = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(named, named_golden);
        assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
        assert_eq!(rmp_serde::from_slice::<SelectExpr>(&named).unwrap(), value);
        assert_eq!(wire_encode(&value).unwrap(), numeric);
        assert_eq!(wire_decode::<SelectExpr>(&numeric).unwrap(), value);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Expected {
    InvalidIdentifier,
    InvalidShape,
    MultipleEntries,
    Decode,
}

fn assert_error(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<SelectExpr>(bytes).expect_err("invalid bytes unexpectedly decoded");
    let matches = matches!(
        (&error, expected),
        (
            StrictIdsError::InvalidIdentifier,
            Expected::InvalidIdentifier
        ) | (StrictIdsError::InvalidShape, Expected::InvalidShape)
            | (StrictIdsError::MultipleEntries, Expected::MultipleEntries)
            | (StrictIdsError::Decode(_), Expected::Decode)
    );
    assert!(
        matches,
        "{bytes:02x?} gave {error:?}, expected {expected:?}"
    );
}

#[test]
fn select_expr_has_handwritten_typed_errors_and_rejects_unknown_or_positional_fields() {
    // The shared contract requires unit id 0 and payload id 1; SelectExpr has payload variants
    // at both ids 0 and 1, so these equivalent typed-error cases are written by hand.
    assert_error(&[0x81, 0x63, 0xc0], Expected::InvalidIdentifier);
    assert_error(&[0x80], Expected::InvalidShape);
    assert_error(&[0xc0], Expected::InvalidShape);
    assert_error(&[0x90], Expected::InvalidShape);
    assert_error(
        &[0x82, 0x04, 0x81, 0x00, 0x90, 0x05, 0xc0],
        Expected::MultipleEntries,
    );
    assert_error(&[0x81, 0x04, 0x81, 0x00, 0xc0], Expected::Decode);
    // A signed marker carrying the valid id 0, a string map key and a bare payload id (Add).
    assert_error(&[0xd0, 0x00], Expected::InvalidIdentifier);
    assert_error(&[0x81, 0xa1, b'x', 0xc0], Expected::InvalidIdentifier);
    assert_error(&[0x00], Expected::InvalidShape);

    // Field has known payload field id 0 (path); deny_unknown_fields rejects id 1.
    assert_error(
        &[0x81, 0x04, 0x82, 0x00, 0x90, 0x01, 0xc0],
        Expected::Decode,
    );
    // A positional payload array is rejected instead of the indexed map.
    assert!(matches!(
        wire_decode::<SelectExpr>(&[0x81, 0x04, 0x91, 0x90]),
        Err(StrictIdsError::PositionalStruct)
    ));
}
