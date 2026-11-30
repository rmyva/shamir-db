use serde::{Deserialize, Serialize};

use crate::wire::codec::tests::derive::typed_error_contract;
use crate::wire::codec::{wire_decode, wire_encode, WireCodec};

// The four variants have four distinct named shapes (null, integer, string, map), so serde's own
// untagged derive resolves each of them unambiguously on the named path.
#[derive(Debug, Clone, PartialEq, WireCodec)]
#[serde(remote = "Self", untagged)]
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
enum LeafTwin {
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
fn untagged_enum_has_exact_numeric_and_named_bytes() {
    for (value, twin, named_golden, wire_golden) in [
        (Leaf::Unit, LeafTwin::Unit, vec![0xc0], vec![0x00]),
        (
            Leaf::Number(7),
            LeafTwin::Number(7),
            vec![0x07],
            vec![0x81, 0x01, 0x07],
        ),
        (
            Leaf::Text("x".into()),
            LeafTwin::Text("x".into()),
            vec![0xa1, b'x'],
            vec![0x81, 0x02, 0xa1, b'x'],
        ),
        (
            Leaf::Pair {
                left: 1,
                right: Some(2),
            },
            LeafTwin::Pair {
                left: 1,
                right: Some(2),
            },
            vec![
                0x82, 0xa4, b'l', b'e', b'f', b't', 0x01, 0xa5, b'r', b'i', b'g', b'h', b't', 0x02,
            ],
            vec![0x81, 0x03, 0x82, 0x00, 0x01, 0x01, 0x02],
        ),
        (
            Leaf::Pair {
                left: 1,
                right: None,
            },
            LeafTwin::Pair {
                left: 1,
                right: None,
            },
            vec![0x81, 0xa4, b'l', b'e', b'f', b't', 0x01],
            vec![0x81, 0x03, 0x81, 0x00, 0x01],
        ),
    ] {
        let named = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(named, named_golden);
        assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
        assert_eq!(rmp_serde::from_slice::<Leaf>(&named).unwrap(), value);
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
