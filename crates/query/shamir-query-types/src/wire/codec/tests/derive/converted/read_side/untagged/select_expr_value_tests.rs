use crate::read::SelectExprValue;
use crate::wire::codec::tests::derive::typed_error_contract;
use crate::wire::codec::{wire_decode, wire_encode};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
enum SelectExprValueTwin {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
}

#[test]
fn select_expr_value_has_exact_numeric_and_named_bytes() {
    let cases = [
        (
            SelectExprValue::Null,
            SelectExprValueTwin::Null,
            &[0xc0][..],
            &[0x00][..],
        ),
        (
            SelectExprValue::Bool(true),
            SelectExprValueTwin::Bool(true),
            &[0xc3],
            &[0x81, 0x01, 0xc3],
        ),
        (
            SelectExprValue::Int(5),
            SelectExprValueTwin::Int(5),
            &[0x05],
            &[0x81, 0x02, 0x05],
        ),
        (
            SelectExprValue::Float(1.5),
            SelectExprValueTwin::Float(1.5),
            &[0xcb, 0x3f, 0xf8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            &[
                0x81, 0x03, 0xcb, 0x3f, 0xf8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            ],
        ),
        (
            SelectExprValue::String("x".into()),
            SelectExprValueTwin::String("x".into()),
            &[0xa1, b'x'],
            &[0x81, 0x04, 0xa1, b'x'],
        ),
    ];

    for (value, twin, named_golden, wire_golden) in cases {
        let named = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(named, named_golden);
        assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
        assert_eq!(
            rmp_serde::from_slice::<SelectExprValue>(&named).unwrap(),
            value
        );
        assert_eq!(wire_encode(&value).unwrap(), wire_golden);
        assert_eq!(wire_decode::<SelectExprValue>(wire_golden).unwrap(), value);
    }

    // The named bytes encode an f64 1.5; serde therefore selects Float, not Int.
    assert_eq!(
        rmp_serde::to_vec_named(&SelectExprValue::Float(1.5)).unwrap(),
        [0xcb, 0x3f, 0xf8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]
    );
}

#[test]
fn select_expr_value_integer_and_boundary_variants_round_trip() {
    for value in [i64::MIN, i64::MAX] {
        let value = SelectExprValue::Int(value);
        let encoded = wire_encode(&value).unwrap();
        assert_eq!(wire_decode::<SelectExprValue>(&encoded).unwrap(), value);
        let named_encoded = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(
            rmp_serde::from_slice::<SelectExprValue>(&named_encoded).unwrap(),
            value
        );
    }

    for value in [SelectExprValue::Bool(false), SelectExprValue::Bool(true)] {
        let encoded = wire_encode(&value).unwrap();
        assert_eq!(wire_decode::<SelectExprValue>(&encoded).unwrap(), value);
    }

    for value in [
        SelectExprValue::String(String::new()),
        SelectExprValue::String("x".into()),
    ] {
        let encoded = wire_encode(&value).unwrap();
        assert_eq!(wire_decode::<SelectExprValue>(&encoded).unwrap(), value);
    }
}

#[test]
fn select_expr_value_follows_the_shared_typed_error_contract() {
    typed_error_contract::assert_cases::<SelectExprValue>("SelectExprValue");
}
