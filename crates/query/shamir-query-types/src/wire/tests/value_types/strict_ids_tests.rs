//! Focused regression tests for StrictIds streaming policy.

use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize, PartialEq)]
struct Item {
    value: String,
}

#[derive(Debug, Deserialize, PartialEq)]
struct Permissive {
    value: Option<String>,
}

#[derive(Debug, Deserialize, PartialEq)]
struct TwoFields {
    first: String,
    second: String,
}

#[derive(Debug, Deserialize, Serialize, PartialEq)]
struct InnerNumber(u16);

#[derive(Debug, Deserialize, Serialize, PartialEq)]
struct AnyNewtype(rmpv::Value);

#[derive(Debug, Deserialize, Serialize, PartialEq)]
struct AnyValues {
    boolean: rmpv::Value,
    integer: rmpv::Value,
    float: rmpv::Value,
    string: rmpv::Value,
    binary: rmpv::Value,
    nil: rmpv::Value,
    optional: Option<rmpv::Value>,
    newtype: AnyNewtype,
    nested_integer_map: rmpv::Value,
}

#[derive(Debug, Deserialize, Serialize, PartialEq)]
struct FullValues {
    scalar: u32,
    optional: Option<u8>,
    newtype: InnerNumber,
    unit: (),
    bytes: serde_bytes::ByteBuf,
}

fn encode_indexed<T: Serialize>(value: &T) -> Vec<u8> {
    wire_encode(value).expect("wire entry point encoding succeeds")
}

#[derive(Debug, Deserialize, PartialEq)]
struct Newtype(Item);
#[derive(Debug, Deserialize, PartialEq)]
enum Choice {
    Payload { value: String },
}

fn decode<T: for<'de> Deserialize<'de>>(
    bytes: &[u8],
) -> Result<T, StrictIdsError<rmp_serde::decode::Error>> {
    wire_decode(bytes)
}

#[test]
fn indexed_struct_scalar_option_newtype_unit_and_bytes_round_trip_through_strict_ids() {
    let value = FullValues {
        scalar: 42,
        optional: Some(7),
        newtype: InnerNumber(513),
        unit: (),
        bytes: serde_bytes::ByteBuf::from(vec![0x11, 0x22]),
    };
    let encoded = encode_indexed(&value);
    assert_eq!(decode::<FullValues>(&encoded).ok(), Some(value));
}

#[test]
fn deserialize_any_values_round_trip_through_indexed_keys_and_strict_ids() {
    // FullValues above is typed field-by-field and does not exercise deserialize_any.
    // rmpv::Value does: round-1 StrictVisitor (which only forwarded map/sequence)
    // would reject bool, integer, float, str, bin, and nil scalar callbacks here.
    // The Option and newtype cases reach any through visit_some/newtype; the nested
    // integer-key map checks that recursive dynamic maps remain supported as well.
    let value = AnyValues {
        boolean: rmpv::Value::Boolean(true),
        integer: rmpv::Value::from(17i64),
        float: rmpv::Value::from(2.5f64),
        string: rmpv::Value::from("dynamic"),
        binary: rmpv::Value::Binary(vec![0x11, 0x22]),
        nil: rmpv::Value::Nil,
        optional: Some(rmpv::Value::from("some")),
        newtype: AnyNewtype(rmpv::Value::from(23u64)),
        nested_integer_map: rmpv::Value::Map(vec![(
            rmpv::Value::from(7i64),
            rmpv::Value::Map(vec![(rmpv::Value::from(9i64), rmpv::Value::Boolean(false))]),
        )]),
    };
    let encoded = encode_indexed(&value);
    assert_eq!(decode::<AnyValues>(&encoded).ok(), Some(value));
}

#[test]
fn numeric_identifier_forms_are_accepted_and_unknown_fields_remain_ignored() {
    let bytes = [0x81, 0xcc, 0x00, 0xa2, b'o', b'k'];
    assert_eq!(
        decode::<Item>(&bytes).ok(),
        Some(Item {
            value: "ok".to_owned()
        })
    );
    // Negative control for mutant "rejects unsigned uint8 identifier markers".
    let uint16 = [0x81, 0xcd, 0x00, 0x00, 0xa2, b'o', b'k'];
    assert_eq!(
        decode::<Item>(&uint16).ok(),
        Some(Item {
            value: "ok".to_owned()
        })
    );
    let uint32 = [0x81, 0xce, 0x00, 0x00, 0x00, 0x00, 0xa2, b'o', b'k'];
    let uint64 = [
        0x81, 0xcf, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xa2, b'o', b'k',
    ];
    assert_eq!(
        decode::<Item>(&uint32).ok(),
        Some(Item {
            value: "ok".to_owned()
        })
    );
    assert_eq!(
        decode::<Item>(&uint64).ok(),
        Some(Item {
            value: "ok".to_owned()
        })
    );
    // Design 3.2: permissive structs ignore unknown numeric ids.
    let unknown = [0x81, 0x01, 0xa2, b'o', b'k'];
    assert_eq!(
        decode::<Permissive>(&unknown).ok(),
        Some(Permissive { value: None })
    );
}

#[test]
fn named_signed_and_byte_identifiers_fail_with_typed_protocol_errors() {
    // Negative control for mutant "accepts a string identifier".
    let named = [0x81, 0xa5, b'v', b'a', b'l', b'u', b'e', 0xa2, b'o', b'k'];
    assert!(matches!(
        decode::<Item>(&named),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    // Negative control for mutant "accepts signed markers even when the value is a valid index".
    let signed_one = [0x82, 0x00, 0xa1, b'a', 0xd0, 0x01, 0xa1, b'b'];
    assert!(matches!(
        decode::<TwoFields>(&signed_one),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    let signed_out_of_range = [0x81, 0xd0, 0xff, 0xa2, b'o', b'k'];
    assert!(matches!(
        decode::<Item>(&signed_out_of_range),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    let byte_key = [0x81, 0xc4, 0x01, b'x', 0xa2, b'o', b'k'];
    assert!(matches!(
        decode::<Item>(&byte_key),
        Err(StrictIdsError::InvalidIdentifier)
    ));
}

#[test]
fn nested_values_and_enum_payloads_keep_strict_identifier_and_shape_checks() {
    let nested_named = [
        0x81, 0x00, 0x81, 0xa5, b'v', b'a', b'l', b'u', b'e', 0xa2, b'o', b'k',
    ];
    assert!(decode::<std::collections::BTreeMap<u8, Item>>(&nested_named).is_err());
    // Negative control for mutant "removes StrictIds from recursively visited map values".
    let nested_signed = [0x81, 0x00, 0x81, 0xd0, 0x01, 0xa2, b'o', b'k'];
    assert!(matches!(
        decode::<std::collections::BTreeMap<u8, Item>>(&nested_signed),
        Err(StrictIdsError::InvalidIdentifier)
    ));

    // Negative control for mutant "does not re-wrap visit_some".
    let nested_option = [0x81, 0xa5, b'v', b'a', b'l', b'u', b'e', 0xa2, b'o', b'k'];
    assert!(matches!(
        decode::<Option<Item>>(&nested_option),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    // Negative control for mutant "does not re-wrap visit_newtype_struct".
    let nested_newtype = [0x81, 0xa5, b'v', b'a', b'l', b'u', b'e', 0xa2, b'o', b'k'];
    assert!(matches!(
        decode::<Newtype>(&nested_newtype),
        Err(StrictIdsError::InvalidIdentifier)
    ));

    // Negative control for mutant "accepts a positional array as a struct-variant payload".
    let positional = [0x81, 0x00, 0x91, 0xa2, b'o', b'k'];
    assert!(matches!(
        decode::<Choice>(&positional),
        Err(StrictIdsError::PositionalStruct)
    ));
    let named_payload = [
        0x81, 0x00, 0x81, 0xa5, b'v', b'a', b'l', b'u', b'e', 0xa2, b'o', b'k',
    ];
    assert!(matches!(
        decode::<Choice>(&named_payload),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    let string_payload = [0x81, 0x00, 0x81, 0xd0, 0x01, 0xa2, b'o', b'k'];
    assert!(matches!(
        decode::<Choice>(&string_payload),
        Err(StrictIdsError::InvalidIdentifier)
    ));

    // Ordinary string values and dynamic string map keys are not identifiers.
    let values = [0x81, 0x00, 0x81, 0xa1, b'x', 0xa2, b'o', b'k'];
    let decoded = decode::<
        std::collections::BTreeMap<u8, std::collections::BTreeMap<String, String>>,
    >(&values);
    assert_eq!(
        decoded.ok(),
        Some([(0, [("x".to_owned(), "ok".to_owned())].into())].into())
    );
}

#[test]
fn positional_struct_is_rejected_at_plain_struct_site() {
    // Negative control for mutant "accepts a positional array as a struct".
    let positional = [0x91, 0xa2, b'o', b'k'];
    assert!(matches!(
        decode::<Item>(&positional),
        Err(StrictIdsError::PositionalStruct)
    ));
}
