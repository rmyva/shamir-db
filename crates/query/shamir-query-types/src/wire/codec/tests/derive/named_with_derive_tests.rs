use crate::wire::codec::tests::derive::typed_error_contract;
use serde::{Deserialize, Serialize};
use shamir_wire_derive::WireCodec;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct TinyPayload {
    code: u8,
    label: String,
}

#[derive(Debug, Clone, PartialEq, WireCodec)]
#[wire_codec(crate = "crate", named_with = "hand_named")]
enum HandNamed {
    Unit,
    Small(TinyPayload),
    Text(String),
    Count(u64),
}

mod hand_named {
    use super::{HandNamed, TinyPayload};
    use serde::de::{Error as _, MapAccess, Visitor};
    use serde::ser::SerializeMap;
    use serde::{Deserializer, Serializer};
    use std::fmt;

    pub fn serialize<S: Serializer>(value: &HandNamed, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(1))?;
        match value {
            HandNamed::Unit => map.serialize_entry("unit", &())?,
            HandNamed::Text(text) => map.serialize_entry("text", text)?,
            HandNamed::Count(count) => map.serialize_entry("count", count)?,
            HandNamed::Small(payload) => map.serialize_entry("small", payload)?,
        }
        map.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<HandNamed, D::Error> {
        struct HandNamedVisitor;
        impl<'de> Visitor<'de> for HandNamedVisitor {
            type Value = HandNamed;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a one-entry hand-named enum map")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<HandNamed, A::Error> {
                let Some(key) = map.next_key::<String>()? else {
                    return Err(A::Error::custom("expected one enum entry"));
                };
                let value = match key.as_str() {
                    "unit" => {
                        map.next_value::<()>()?;
                        HandNamed::Unit
                    }
                    "text" => HandNamed::Text(map.next_value()?),
                    "count" => HandNamed::Count(map.next_value()?),
                    "small" => HandNamed::Small(map.next_value::<TinyPayload>()?),
                    _ => {
                        return Err(A::Error::unknown_variant(
                            &key,
                            &["unit", "text", "count", "small"],
                        ))
                    }
                };
                if map.next_key::<serde::de::IgnoredAny>()?.is_some() {
                    return Err(A::Error::custom("expected exactly one enum entry"));
                }
                Ok(value)
            }
        }
        deserializer.deserialize_map(HandNamedVisitor)
    }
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
#[wire_codec(crate = "crate", named_with = "recursive_named")]
enum ToyOp {
    Leaf(u64),
    Nested(ToyBatch),
}

mod recursive_named {
    use super::{ToyBatch, ToyOp};
    use serde::de::{Error as _, MapAccess, Visitor};
    use serde::ser::SerializeMap;
    use serde::{Deserializer, Serializer};
    use std::fmt;

    pub fn serialize<S: Serializer>(value: &ToyOp, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(1))?;
        match value {
            ToyOp::Leaf(value) => map.serialize_entry("leaf", value)?,
            ToyOp::Nested(batch) => map.serialize_entry("nested", batch)?,
        }
        map.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<ToyOp, D::Error> {
        struct ToyOpVisitor;
        impl<'de> Visitor<'de> for ToyOpVisitor {
            type Value = ToyOp;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a one-entry toy operation map")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<ToyOp, A::Error> {
                let Some(key) = map.next_key::<String>()? else {
                    return Err(A::Error::custom("expected one operation entry"));
                };
                let value = match key.as_str() {
                    "leaf" => ToyOp::Leaf(map.next_value()?),
                    "nested" => ToyOp::Nested(map.next_value::<ToyBatch>()?),
                    _ => return Err(A::Error::unknown_variant(&key, &["leaf", "nested"])),
                };
                if map.next_key::<serde::de::IgnoredAny>()?.is_some() {
                    return Err(A::Error::custom("expected exactly one operation entry"));
                }
                Ok(value)
            }
        }
        deserializer.deserialize_map(ToyOpVisitor)
    }
}

#[test]
fn named_with_uses_handwritten_named_bytes_and_numeric_derive_for_each_variant() {
    let cases: [(HandNamed, &[u8], &[u8]); 4] = [
        (
            HandNamed::Unit,
            &[0x81, 0xa4, b'u', b'n', b'i', b't', 0xc0],
            &[0x00],
        ),
        (
            HandNamed::Small(TinyPayload {
                code: 7,
                label: "x".into(),
            }),
            &[
                0x81, 0xa5, b's', b'm', b'a', b'l', b'l', 0x82, 0xa4, b'c', b'o', b'd', b'e', 0x07,
                0xa5, b'l', b'a', b'b', b'e', b'l', 0xa1, b'x',
            ],
            &[0x81, 0x01, 0x82, 0x00, 0x07, 0x01, 0xa1, b'x'],
        ),
        (
            HandNamed::Text("hi".into()),
            &[0x81, 0xa4, b't', b'e', b'x', b't', 0xa2, b'h', b'i'],
            &[0x81, 0x02, 0xa2, b'h', b'i'],
        ),
        (
            HandNamed::Count(9),
            &[0x81, 0xa5, b'c', b'o', b'u', b'n', b't', 0x09],
            &[0x81, 0x03, 0x09],
        ),
    ];

    for (value, named_golden, numeric_golden) in cases {
        let named = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(named, named_golden);
        assert_eq!(
            rmp_serde::from_slice::<HandNamed>(named_golden).unwrap(),
            value
        );
        assert_eq!(
            crate::wire::codec::wire_encode(&value).unwrap(),
            numeric_golden
        );
        assert_eq!(
            crate::wire::codec::wire_decode::<HandNamed>(numeric_golden).unwrap(),
            value
        );
    }
}

#[test]
fn named_with_toy_obeys_shared_typed_errors_and_positional_struct_rejection() {
    typed_error_contract::assert_cases::<HandNamed>("HandNamed");
    let positional_payload = [0x81, 0x01, 0x91, 0x07];
    assert!(matches!(
        crate::wire::codec::wire_decode::<HandNamed>(&positional_payload),
        Err(crate::wire::codec::StrictIdsError::PositionalStruct)
    ));
}

#[test]
fn named_with_supports_indirect_recursive_serde_struct_cycles() {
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

    let named = rmp_serde::to_vec_named(&value).unwrap();
    assert_eq!(rmp_serde::from_slice::<ToyOp>(&named).unwrap(), value);
}
