use crate::wire::codec::tests::derive::typed_error_contract;
use serde::{Deserialize, Serialize};
use shamir_wire_derive::WireCodec;
use std::fmt;

#[derive(Debug, Clone, PartialEq, WireCodec)]
#[serde(deny_unknown_fields)]
#[wire_codec(crate = "crate")]
enum Recursive {
    Stop,
    Wrap {
        inner: Box<Recursive>,
    },
    Pair {
        left: Box<Recursive>,
        children: Vec<Recursive>,
        #[serde(default)]
        count: u8,
        #[serde(skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, WireCodec)]
#[serde(deny_unknown_fields)]
#[wire_codec(crate = "crate")]
enum Adjacent {
    Unit,
    Value(u8),
    Named { text: String },
}

#[derive(Debug, Clone, PartialEq, WireCodec)]
#[serde(deny_unknown_fields)]
#[wire_codec(crate = "crate")]
enum AttributeCoverage {
    #[serde(rename = "unit_alias")]
    Unit,
    #[serde(rename = "new_alias")]
    Newtype(Option<Vec<u8>>),
    Struct {
        #[serde(default, skip_serializing_if = "Option::is_none", alias = "legacy")]
        optional: Option<u8>,
        #[serde(default)]
        bytes: Vec<u8>,
        #[serde(with = "serde_bytes")]
        blob: Vec<u8>,
        #[serde(deserialize_with = "deserialize_number")]
        amount: u8,
    },
}

fn deserialize_number<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    u8::deserialize(d)
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Closed {
    value: Option<u8>,
}
#[derive(Debug, Deserialize, PartialEq)]
struct Permissive {
    value: Option<u8>,
}

/// `Self` in field types must not leak into the generated payload structs or the visitor,
/// where `Self` means the generated type, not this enum (#2738).
#[derive(Debug, Clone, PartialEq, WireCodec)]
#[wire_codec(crate = "crate")]
enum SelfShaped {
    Stop,
    Wrap { inner: Box<Self> },
    Branch(Vec<Self>),
}

/// A field named `serializer` used to shadow the `Serialize` method's parameter, and a
/// module-local `Id` used to shadow the decoder's numeric-key helper (#2739).
#[derive(Debug, Clone, PartialEq, WireCodec)]
#[wire_codec(crate = "crate")]
enum ShadowedNames {
    Data { serializer: String },
    Changed(Id),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Id(u64);

#[test]
fn self_in_field_types_is_normalized_to_the_enum() {
    let value = SelfShaped::Wrap {
        inner: Box::new(SelfShaped::Branch(vec![SelfShaped::Stop])),
    };
    // Wrap=1, struct field `inner`=0, Branch=2, one Stop=0.
    assert_eq!(
        crate::wire::codec::wire_encode(&value).unwrap(),
        vec![0x81, 0x01, 0x81, 0x00, 0x81, 0x02, 0x91, 0x00]
    );
    assert_eq!(round_trip(value.clone()), value);
    assert_eq!(
        round_trip(SelfShaped::Branch(vec![
            SelfShaped::Stop,
            SelfShaped::Wrap {
                inner: Box::new(SelfShaped::Stop)
            },
        ])),
        SelfShaped::Branch(vec![
            SelfShaped::Stop,
            SelfShaped::Wrap {
                inner: Box::new(SelfShaped::Stop)
            },
        ])
    );
}

#[test]
fn user_names_do_not_capture_generated_decoder_names() {
    let value = ShadowedNames::Data {
        serializer: "s".into(),
    };
    assert_eq!(round_trip(value.clone()), value);
    // Changed=1, the newtype payload is the u64 itself.
    assert_eq!(
        crate::wire::codec::wire_encode(&ShadowedNames::Changed(Id(5))).unwrap(),
        vec![0x81, 0x01, 0x05]
    );
    assert_eq!(
        round_trip(ShadowedNames::Changed(Id(5))),
        ShadowedNames::Changed(Id(5))
    );
}

fn round_trip<T>(value: T) -> T
where
    T: Serialize + for<'de> Deserialize<'de> + PartialEq + fmt::Debug,
{
    let bytes = crate::wire::codec::wire_encode(&value).unwrap();
    let decoded = crate::wire::codec::wire_decode(&bytes).unwrap();
    assert_eq!(decoded, value);
    decoded
}

fn assert_error<T: serde::de::DeserializeOwned + std::fmt::Debug>(
    bytes: &[u8],
    expected: typed_error_contract::Expected,
) {
    let error = crate::wire::codec::wire_decode::<T>(bytes).unwrap_err();
    assert!(typed_error_contract::matches(&error, expected), "{error:?}");
}

#[test]
fn plain_serializers_see_only_the_numeric_enum_form() {
    for (value, golden) in [
        (Adjacent::Unit, vec![0x00]),
        (Adjacent::Value(7), vec![0x81, 0x01, 0x07]),
    ] {
        assert_eq!(rmp_serde::to_vec_named(&value).unwrap(), golden);
        assert_eq!(rmp_serde::from_slice::<Adjacent>(&golden).unwrap(), value);
    }
    // "Unit" and {"Value": 7}: the variant names are not identifiers.
    let unit = [0xa4, b'U', b'n', b'i', b't'];
    let newtype = [0x81, 0xa5, b'V', b'a', b'l', b'u', b'e', 0x07];
    assert!(rmp_serde::from_slice::<Adjacent>(&unit).is_err());
    assert!(rmp_serde::from_slice::<Adjacent>(&newtype).is_err());
}

#[test]
fn recursive_derive_bytes_and_depth_8() {
    let values = [
        (Recursive::Stop, vec![0x00]),
        (
            Recursive::Wrap {
                inner: Box::new(Recursive::Stop),
            },
            vec![0x81, 0x01, 0x81, 0x00, 0x00],
        ),
        (
            Recursive::Pair {
                left: Box::new(Recursive::Stop),
                children: vec![],
                count: 3,
                note: None,
            },
            // `note` is None and skipped, so the payload map has three entries, not four.
            vec![0x81, 0x02, 0x83, 0x00, 0x00, 0x01, 0x90, 0x02, 0x03],
        ),
    ];
    for (value, golden) in values {
        assert_eq!(crate::wire::codec::wire_encode(&value).unwrap(), golden);
        assert_eq!(round_trip(value.clone()), value);
    }
    let deep = (0..8).fold(Recursive::Stop, |inner, _| Recursive::Wrap {
        inner: Box::new(inner),
    });
    assert_eq!(round_trip(deep.clone()), deep);
}

#[test]
fn unit_newtype_and_struct_derive_bytes_and_depth_8() {
    for (value, golden) in [
        (Adjacent::Unit, vec![0x00]),
        (Adjacent::Value(7), vec![0x81, 0x01, 0x07]),
        (
            Adjacent::Named { text: "x".into() },
            vec![0x81, 0x02, 0x81, 0x00, 0xa1, b'x'],
        ),
    ] {
        assert_eq!(crate::wire::codec::wire_encode(&value).unwrap(), golden);
        assert_eq!(round_trip(value.clone()), value);
    }
    let deep = (0..8).fold(Adjacent::Value(1), |inner, _| Adjacent::Named {
        text: format!("{inner:?}"),
    });
    assert_eq!(round_trip(deep.clone()), deep);
}

#[test]
fn observed_combinations_have_numeric_behavior() {
    let value = AttributeCoverage::Struct {
        optional: Some(2),
        bytes: vec![3],
        blob: vec![4, 5],
        amount: 6,
    };
    assert_eq!(
        crate::wire::codec::wire_encode(&value).unwrap(),
        [
            0x81, 0x02, 0x84, 0x00, 0x02, 0x01, 0x91, 0x03, 0x02, 0xc4, 0x02, 0x04, 0x05, 0x03,
            0x06
        ]
    );
    assert_eq!(round_trip(value.clone()), value);
    assert_eq!(round_trip(AttributeCoverage::Unit), AttributeCoverage::Unit);
    assert_eq!(
        round_trip(AttributeCoverage::Newtype(Some(vec![7]))),
        AttributeCoverage::Newtype(Some(vec![7]))
    );
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct ToyBatch {
    items: Vec<ToyEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct ToyEntry {
    op: ToyOp,
}

#[derive(Debug, Clone, PartialEq, WireCodec)]
#[wire_codec(crate = "crate")]
enum ToyOp {
    Leaf(u64),
    Nested(ToyBatch),
}

#[test]
fn derive_supports_indirect_recursive_serde_struct_cycles() {
    let value = ToyOp::Nested(ToyBatch {
        items: vec![ToyEntry {
            op: ToyOp::Nested(ToyBatch {
                items: vec![ToyEntry { op: ToyOp::Leaf(7) }],
            }),
        }],
    });

    // Derivation: Nested=1, Batch.items=0, one Entry, Entry.op=0; then another Nested
    // batch and finally Leaf=0 carrying 7.
    let numeric = [
        0x81, 0x01, 0x81, 0x00, 0x91, 0x81, 0x00, 0x81, 0x01, 0x81, 0x00, 0x91, 0x81, 0x00, 0x81,
        0x00, 0x07,
    ];
    assert_eq!(crate::wire::codec::wire_encode(&value).unwrap(), numeric);
    assert_eq!(
        crate::wire::codec::wire_decode::<ToyOp>(&numeric).unwrap(),
        value
    );
    // A newtype struct payload in positional form is refused.
    assert!(matches!(
        crate::wire::codec::wire_decode::<ToyOp>(&[0x81, 0x01, 0x91, 0x90]),
        Err(crate::wire::codec::StrictIdsError::PositionalStruct)
    ));
}

#[test]
fn shared_typed_error_contract_for_each_derived_toy() {
    for &(bytes, expected) in typed_error_contract::CASES {
        assert_error::<Recursive>(bytes, expected);
        assert_error::<Adjacent>(bytes, expected);
        assert_error::<AttributeCoverage>(bytes, expected);
    }
    // A unit variant given a non-nil payload; a nil payload is the valid unit form.
    assert_error::<Recursive>(&[0x81, 0x00, 0x01], typed_error_contract::Expected::Decode);
    assert_eq!(
        crate::wire::codec::wire_decode::<Recursive>(&[0x81, 0x00, 0xc0]).unwrap(),
        Recursive::Stop
    );
    assert_error::<Closed>(
        &[0x82, 0x00, 0xc0, 0x01, 0xc0],
        typed_error_contract::Expected::Decode,
    );
    assert_eq!(
        crate::wire::codec::wire_decode::<Permissive>(&[0x82, 0x00, 0xc0, 0x09, 0xc0]).unwrap(),
        Permissive { value: None }
    );
}
