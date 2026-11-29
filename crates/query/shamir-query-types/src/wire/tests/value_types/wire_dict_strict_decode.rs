//! Standalone StrictIds decoder evidence. Registered by the wire test module.
//!
//! This proof is deliberately limited: it covers derived local structs and
//! enums using MessagePack's external enum representations, but does not claim
//! to handle every serde adapter, custom seed, internally/adjacently tagged
//! enum, or every possible nested access strategy.

use rmp::encode::{write_array_len, write_map_len, write_nil, write_uint};
use serde::de::{self, DeserializeSeed, EnumAccess, MapAccess, SeqAccess, VariantAccess, Visitor};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::io::Cursor;

/// Wraps a serde deserializer, applying identifier and shape policy while
/// recursively wrapping map keys, values, enum accesses, and variant payloads.
struct Strict<D>(D);

impl<'de, D: de::Deserializer<'de>> de::Deserializer<'de> for Strict<D> {
    type Error = D::Error;

    fn deserialize_identifier<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        struct UnsignedOnly<V>(V);
        impl<'de, V: Visitor<'de>> Visitor<'de> for UnsignedOnly<V> {
            type Value = V::Value;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an unsigned integer identifier")
            }
            fn visit_u64<E: de::Error>(self, id: u64) -> Result<V::Value, E> {
                self.0.visit_u64(id)
            }
            fn visit_u128<E: de::Error>(self, id: u128) -> Result<V::Value, E> {
                self.0.visit_u128(id)
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<V::Value, E> {
                Err(E::custom("string identifier rejected by StrictIds"))
            }
            fn visit_borrowed_str<E: de::Error>(self, _: &'de str) -> Result<V::Value, E> {
                Err(E::custom("string identifier rejected by StrictIds"))
            }
            fn visit_string<E: de::Error>(self, _: String) -> Result<V::Value, E> {
                Err(E::custom("string identifier rejected by StrictIds"))
            }
        }
        self.0.deserialize_any(UnsignedOnly(visitor))
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, D::Error> {
        struct MapOnly<V>(V);
        impl<'de, V: Visitor<'de>> Visitor<'de> for MapOnly<V> {
            type Value = V::Value;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.expecting(f)
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<V::Value, A::Error> {
                self.0.visit_map(StrictMap(map))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, _: A) -> Result<V::Value, A::Error> {
                Err(de::Error::custom("struct sequence rejected by StrictIds"))
            }
        }
        self.0.deserialize_struct(name, fields, MapOnly(visitor))
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, D::Error> {
        struct EnumOnly<V>(V);
        impl<'de, V: Visitor<'de>> Visitor<'de> for EnumOnly<V> {
            type Value = V::Value;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.expecting(f)
            }
            fn visit_enum<A: EnumAccess<'de>>(self, access: A) -> Result<V::Value, A::Error> {
                self.0.visit_enum(StrictEnum(access))
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<V::Value, E> {
                Err(E::custom("string enum identifier rejected by StrictIds"))
            }
            fn visit_borrowed_str<E: de::Error>(self, _: &'de str) -> Result<V::Value, E> {
                Err(E::custom("string enum identifier rejected by StrictIds"))
            }
        }
        self.0.deserialize_enum(name, variants, EnumOnly(visitor))
    }

    fn deserialize_any<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_any(v)
    }
    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        n: &'static str,
        v: V,
    ) -> Result<V::Value, D::Error> {
        struct StrictNewtype<V>(V);
        impl<'de, V: Visitor<'de>> Visitor<'de> for StrictNewtype<V> {
            type Value = V::Value;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.expecting(f)
            }
            fn visit_newtype_struct<D: de::Deserializer<'de>>(
                self,
                d: D,
            ) -> Result<V::Value, D::Error> {
                self.0.visit_newtype_struct(Strict(d))
            }
        }
        self.0.deserialize_newtype_struct(n, StrictNewtype(v))
    }
    fn deserialize_option<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        struct StrictOption<V>(V);
        impl<'de, V: Visitor<'de>> Visitor<'de> for StrictOption<V> {
            type Value = V::Value;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.expecting(f)
            }
            fn visit_none<E: de::Error>(self) -> Result<V::Value, E> {
                self.0.visit_none()
            }
            fn visit_unit<E: de::Error>(self) -> Result<V::Value, E> {
                self.0.visit_unit()
            }
            fn visit_some<D: de::Deserializer<'de>>(self, d: D) -> Result<V::Value, D::Error> {
                self.0.visit_some(Strict(d))
            }
        }
        self.0.deserialize_option(StrictOption(v))
    }
    fn deserialize_unit<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_unit(v)
    }
    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        n: &'static str,
        v: V,
    ) -> Result<V::Value, D::Error> {
        self.0.deserialize_unit_struct(n, v)
    }
    fn deserialize_seq<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_seq(StrictVisitor(v))
    }
    fn deserialize_tuple<V: Visitor<'de>>(self, n: usize, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_tuple(n, StrictVisitor(v))
    }
    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        n: &'static str,
        l: usize,
        v: V,
    ) -> Result<V::Value, D::Error> {
        self.0.deserialize_tuple_struct(n, l, StrictVisitor(v))
    }
    fn deserialize_map<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_map(v)
    }
    fn deserialize_bool<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_bool(v)
    }
    fn deserialize_i8<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_i8(v)
    }
    fn deserialize_i16<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_i16(v)
    }
    fn deserialize_i32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_i32(v)
    }
    fn deserialize_i64<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_i64(v)
    }
    fn deserialize_i128<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_i128(v)
    }
    fn deserialize_u8<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_u8(v)
    }
    fn deserialize_u16<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_u16(v)
    }
    fn deserialize_u32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_u32(v)
    }
    fn deserialize_u64<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_u64(v)
    }
    fn deserialize_u128<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_u128(v)
    }
    fn deserialize_f32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_f32(v)
    }
    fn deserialize_f64<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_f64(v)
    }
    fn deserialize_char<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_char(v)
    }
    fn deserialize_str<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_str(v)
    }
    fn deserialize_string<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_string(v)
    }
    fn deserialize_bytes<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_bytes(v)
    }
    fn deserialize_byte_buf<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_byte_buf(v)
    }
    fn deserialize_ignored_any<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_ignored_any(v)
    }
}

struct StrictVisitor<V>(V);
impl<'de, V: Visitor<'de>> Visitor<'de> for StrictVisitor<V> {
    type Value = V::Value;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.expecting(f)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, a: A) -> Result<V::Value, A::Error> {
        self.0.visit_seq(StrictSeq(a))
    }
    fn visit_map<A: MapAccess<'de>>(self, a: A) -> Result<V::Value, A::Error> {
        self.0.visit_map(StrictMap(a))
    }
}
struct StrictMap<A>(A);
impl<'de, A: MapAccess<'de>> MapAccess<'de> for StrictMap<A> {
    type Error = A::Error;
    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Self::Error> {
        self.0.next_key_seed(StrictSeed(seed))
    }
    fn next_value_seed<V: DeserializeSeed<'de>>(
        &mut self,
        seed: V,
    ) -> Result<V::Value, Self::Error> {
        self.0.next_value_seed(StrictSeed(seed))
    }
    fn size_hint(&self) -> Option<usize> {
        self.0.size_hint()
    }
}
struct StrictSeq<A>(A);
impl<'de, A: SeqAccess<'de>> SeqAccess<'de> for StrictSeq<A> {
    type Error = A::Error;
    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Self::Error> {
        self.0.next_element_seed(StrictSeed(seed))
    }
    fn size_hint(&self) -> Option<usize> {
        self.0.size_hint()
    }
}
struct StrictSeed<S>(S);
impl<'de, S: DeserializeSeed<'de>> DeserializeSeed<'de> for StrictSeed<S> {
    type Value = S::Value;
    fn deserialize<D: de::Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        self.0.deserialize(Strict(d))
    }
}
struct StrictEnum<A>(A);
impl<'de, A: EnumAccess<'de>> EnumAccess<'de> for StrictEnum<A> {
    type Error = A::Error;
    type Variant = StrictVariant<A::Variant>;
    fn variant_seed<V: DeserializeSeed<'de>>(
        self,
        seed: V,
    ) -> Result<(V::Value, Self::Variant), Self::Error> {
        let (v, a) = self.0.variant_seed(StrictSeed(seed))?;
        Ok((v, StrictVariant(a)))
    }
}
struct StrictVariant<A>(A);
impl<'de, A: VariantAccess<'de>> VariantAccess<'de> for StrictVariant<A> {
    type Error = A::Error;
    fn unit_variant(self) -> Result<(), Self::Error> {
        self.0.unit_variant()
    }
    fn newtype_variant_seed<T: DeserializeSeed<'de>>(
        self,
        seed: T,
    ) -> Result<T::Value, Self::Error> {
        self.0.newtype_variant_seed(StrictSeed(seed))
    }
    fn tuple_variant<V: Visitor<'de>>(self, n: usize, v: V) -> Result<V::Value, Self::Error> {
        self.0.tuple_variant(n, StrictVisitor(v))
    }
    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, Self::Error> {
        struct MapVariant<V>(V);
        impl<'de, V: Visitor<'de>> Visitor<'de> for MapVariant<V> {
            type Value = V::Value;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.expecting(f)
            }
            fn visit_map<A: MapAccess<'de>>(self, a: A) -> Result<V::Value, A::Error> {
                self.0.visit_map(StrictMap(a))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, _: A) -> Result<V::Value, A::Error> {
                Err(de::Error::custom(
                    "struct-variant sequence rejected by StrictIds",
                ))
            }
        }
        self.0.struct_variant(fields, MapVariant(v))
    }
}

#[derive(Debug, Deserialize, Serialize, PartialEq)]
struct Record {
    #[serde(rename = "value")]
    value: u8,
}
#[derive(Debug, Deserialize, Serialize, PartialEq)]
struct RecordNewtype(Record);
#[derive(Debug, Deserialize, Serialize, PartialEq)]
enum Choice {
    Unit,
    Pair(u8, u8),
    Data { value: u8 },
}
fn one_field_map(id: u8, value: u8) -> Vec<u8> {
    let mut bytes = Vec::new();
    write_map_len(&mut bytes, 1).unwrap();
    write_uint(&mut bytes, id as u64).unwrap();
    write_uint(&mut bytes, value as u64).unwrap();
    bytes
}

pub(super) fn decode<T: for<'de> Deserialize<'de>>(
    bytes: &[u8],
) -> Result<T, rmp_serde::decode::Error> {
    let mut de = rmp_serde::Deserializer::new(Cursor::new(bytes));
    T::deserialize(Strict(&mut de))
}

fn assert_fixture(name: &str, bytes: &[u8]) {
    let fixtures: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../test-vectors/wire-dict-spike.json"
    ))
    .unwrap();
    let actual = bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    assert_eq!(
        Some(actual.as_str()),
        fixtures["strict_decode_oracles"][name].as_str(),
        "fixture mismatch for {name}"
    );
}

#[test]
fn unsigned_identifier_struct_roundtrips_and_string_identifier_is_rejected() {
    // Catches a mutation that allows a field-name string instead of requiring an unsigned dictionary id.
    let value = Record { value: 7 };
    let bytes = one_field_map(0, 7);
    assert_fixture("numeric_struct_map", &bytes);
    assert_eq!(decode::<Record>(&bytes).unwrap(), value);
    let named = rmp_serde::to_vec_named(&value).unwrap();
    assert_fixture("named_struct_negative", &named);
    assert!(decode::<Record>(&named).is_err());
    // Catches accepting a signed negative-fixint field key as an identifier.
    let negative_key = [0x81, 0xff, 0x07];
    assert_fixture("signed_negative_fixint_key_negative", &negative_key);
    assert!(decode::<Record>(&negative_key).is_err());
    // Catches rejecting a non-fixint unsigned key marker despite its valid uint value.
    let uint8_key = [0x81, 0xcc, 0x00, 0x07];
    assert_fixture("uint8_struct_map", &uint8_key);
    assert_eq!(decode::<Record>(&uint8_key).unwrap(), Record { value: 7 });
}

#[test]
fn option_and_newtype_record_decoding_keep_strict_wrapper_recursive() {
    let named = rmp_serde::to_vec_named(&Some(Record { value: 7 })).unwrap();
    // Catches removing Strict from visit_some, which lets a nested Option accept a named identifier.
    assert_fixture("nested_option_named_negative", &named);
    assert!(decode::<Option<Record>>(&named).is_err());

    let named_newtype = rmp_serde::to_vec_named(&RecordNewtype(Record { value: 7 })).unwrap();
    // Catches removing Strict from visit_newtype_struct, which lets a newtype's record accept a named identifier.
    assert_fixture("newtype_record_named_negative", &named_newtype);
    assert!(decode::<RecordNewtype>(&named_newtype).is_err());
}

#[test]
fn struct_sequence_is_rejected_but_map_roundtrip_is_meaningful() {
    // Catches a mutation that routes struct decoding through positional sequences.
    let bytes = one_field_map(0, 9);
    assert_fixture("numeric_struct_map_value_9", &bytes);
    assert_eq!(decode::<Record>(&bytes).unwrap(), Record { value: 9 });
    let sequence = rmp_serde::to_vec(&(9u8,)).unwrap();
    assert_fixture("positional_struct_negative", &sequence);
    assert!(decode::<Record>(&sequence).is_err());
}

#[test]
fn external_enum_map_and_struct_variant_payload_shape_are_checked() {
    // Catches a mutation that accepts a struct-variant payload array where the external map form requires a map.
    let mut unit = Vec::new();
    write_map_len(&mut unit, 1).unwrap();
    write_uint(&mut unit, 0).unwrap();
    write_nil(&mut unit).unwrap();
    assert_fixture("unit_enum", &unit);
    assert_eq!(decode::<Choice>(&unit).unwrap(), Choice::Unit);
    let mut pair = Vec::new();
    write_map_len(&mut pair, 1).unwrap();
    write_uint(&mut pair, 1).unwrap();
    write_array_len(&mut pair, 2).unwrap();
    write_uint(&mut pair, 2).unwrap();
    write_uint(&mut pair, 3).unwrap();
    assert_fixture("tuple_variant", &pair);
    assert_eq!(decode::<Choice>(&pair).unwrap(), Choice::Pair(2, 3));
    let mut data_map = Vec::new();
    write_map_len(&mut data_map, 1).unwrap();
    write_uint(&mut data_map, 2).unwrap();
    write_map_len(&mut data_map, 1).unwrap();
    write_uint(&mut data_map, 0).unwrap();
    write_uint(&mut data_map, 4).unwrap();
    assert_fixture("struct_enum_map", &data_map);
    assert_eq!(
        decode::<Choice>(&data_map).unwrap(),
        Choice::Data { value: 4 }
    );
    let mut data_seq = Vec::new();
    write_map_len(&mut data_seq, 1).unwrap();
    write_uint(&mut data_seq, 2).unwrap();
    write_array_len(&mut data_seq, 1).unwrap();
    write_uint(&mut data_seq, 4).unwrap();
    assert_fixture("struct_enum_sequence_negative", &data_seq);
    assert!(decode::<Choice>(&data_seq).is_err());
}
