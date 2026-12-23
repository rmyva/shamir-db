use crate::wire::codec::tests::derive::typed_error_contract;
use crate::wire::codec::{wire_decode, wire_encode, WireCodec};

// Variants of four distinct shapes: unit, integer, string and struct.
#[derive(Debug, Clone, PartialEq, WireCodec)]
#[wire_codec(crate = "crate")]
enum Leaf {
    Unit,
    Number(u8),
    Text(String),
    Pair {
        left: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        right: Option<u8>,
    },
}

#[test]
fn mixed_shape_enum_has_exact_numeric_bytes() {
    for (value, wire_golden) in [
        (Leaf::Unit, vec![0x00]),
        (Leaf::Number(7), vec![0x81, 0x01, 0x07]),
        (Leaf::Text("x".into()), vec![0x81, 0x02, 0xa1, b'x']),
        (
            Leaf::Pair {
                left: 1,
                right: Some(2),
            },
            vec![0x81, 0x03, 0x82, 0x00, 0x01, 0x01, 0x02],
        ),
        (
            Leaf::Pair {
                left: 1,
                right: None,
            },
            vec![0x81, 0x03, 0x81, 0x00, 0x01],
        ),
    ] {
        assert_eq!(wire_encode(&value).unwrap(), wire_golden);
        assert_eq!(wire_decode::<Leaf>(&wire_golden).unwrap(), value);
    }
}

#[test]
fn untagged_enum_follows_the_shared_typed_error_contract() {
    typed_error_contract::assert_cases::<Leaf>("Leaf");
    // The numeric path never retries shapes: a number under the text id is a type error.
    let error = wire_decode::<Leaf>(&[0x81, 0x02, 0x07]).unwrap_err();
    assert!(
        typed_error_contract::matches(&error, typed_error_contract::Expected::Decode),
        "{error:?}"
    );
}
