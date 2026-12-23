use crate::read::SelectExprValue;
use crate::wire::codec::tests::derive::typed_error_contract;
use crate::wire::codec::{wire_decode, wire_encode};

#[test]
fn select_expr_value_has_exact_numeric_bytes_and_refuses_named_frames() {
    let cases: [(SelectExprValue, &[u8]); 5] = [
        (SelectExprValue::Null, &[0x00]),
        (SelectExprValue::Bool(true), &[0x81, 0x01, 0xc3]),
        (SelectExprValue::Int(5), &[0x81, 0x02, 0x05]),
        (
            SelectExprValue::Float(1.5),
            &[
                0x81, 0x03, 0xcb, 0x3f, 0xf8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            ],
        ),
        (
            SelectExprValue::String("x".into()),
            &[0x81, 0x04, 0xa1, b'x'],
        ),
    ];

    for (value, wire_golden) in cases {
        assert_eq!(wire_encode(&value).unwrap(), wire_golden);
        // Numeric-only serde: direct serialization equals the wire bytes.
        assert_eq!(rmp_serde::to_vec_named(&value).unwrap(), wire_golden);
        assert_eq!(wire_decode::<SelectExprValue>(wire_golden).unwrap(), value);
        assert_eq!(
            rmp_serde::from_slice::<SelectExprValue>(wire_golden).unwrap(),
            value
        );
    }

    // The former raw named frames (nil/bool/int/float/string) are refused on
    // both decode channels.
    let legacy_named: [&[u8]; 5] = [
        &[0xc0],
        &[0xc3],
        &[0x05],
        &[0xcb, 0x3f, 0xf8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        &[0xa1, b'x'],
    ];
    for named_golden in legacy_named {
        assert!(
            wire_decode::<SelectExprValue>(named_golden).is_err(),
            "{named_golden:02x?}"
        );
        assert!(
            rmp_serde::from_slice::<SelectExprValue>(named_golden).is_err(),
            "{named_golden:02x?}"
        );
    }
}

#[test]
fn select_expr_value_integer_and_boundary_variants_round_trip() {
    for value in [i64::MIN, i64::MAX] {
        let value = SelectExprValue::Int(value);
        let encoded = wire_encode(&value).unwrap();
        assert_eq!(wire_decode::<SelectExprValue>(&encoded).unwrap(), value);
        assert_eq!(rmp_serde::to_vec_named(&value).unwrap(), encoded);
        assert_eq!(
            rmp_serde::from_slice::<SelectExprValue>(&encoded).unwrap(),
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
