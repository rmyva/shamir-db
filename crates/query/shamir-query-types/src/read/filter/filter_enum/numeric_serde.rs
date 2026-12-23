//! Shared numeric-only serde plumbing for read-side wire types.

use serde::de::{self, DeserializeSeed, EnumAccess, MapAccess, VariantAccess, Visitor};
use serde::Serialize;
use std::fmt;
use std::marker::PhantomData;

use crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER;
use crate::wire::codec::indexed_keys::serialize_indexed;

/// Serializes `T` through the indexed-keys adapter so hand-written wire
/// payloads emit numeric member keys on every serializer (wire or direct).
pub(crate) struct NumericValue<'a, T: ?Sized>(pub(crate) &'a T);

impl<T: Serialize + ?Sized> Serialize for NumericValue<'_, T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize_indexed(self.0, serializer)
    }
}

/// Reads a `T` whose nested payloads must stay strictly numeric, even without
/// the outer `StrictIds` wrapper (direct `rmp_serde` decodes).
pub(crate) struct NumericKeys<D>(D);

impl<D> NumericKeys<D> {
    pub(crate) fn new(deserializer: D) -> Self {
        Self(deserializer)
    }
}

impl<'de, D: serde::Deserializer<'de>> serde::Deserializer<'de> for NumericKeys<D> {
    type Error = D::Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        // Manual decoders calling `deserialize_any` strip numeric wrappers and
        // wrap child payloads explicitly via `next_numeric_value`, while
        // derived types use `deserialize_struct`/`deserialize_enum`/...; this
        // keeps wrapper depth bounded.
        self.0.deserialize_any(visitor)
    }
    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_bool(visitor)
    }
    fn deserialize_i8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_i8(visitor)
    }
    fn deserialize_i16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_i16(visitor)
    }
    fn deserialize_i32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_i32(visitor)
    }
    fn deserialize_i64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_i64(visitor)
    }
    fn deserialize_i128<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_i128(visitor)
    }
    fn deserialize_u8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_u8(visitor)
    }
    fn deserialize_u16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_u16(visitor)
    }
    fn deserialize_u32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_u32(visitor)
    }
    fn deserialize_u64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_u64(visitor)
    }
    fn deserialize_u128<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_u128(visitor)
    }
    fn deserialize_f32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_f32(visitor)
    }
    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_f64(visitor)
    }
    fn deserialize_char<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_char(visitor)
    }
    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_str(visitor)
    }
    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_string(visitor)
    }
    fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_bytes(visitor)
    }
    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_byte_buf(visitor)
    }
    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        struct OptionVisitor<V>(V);
        impl<'de, V: Visitor<'de>> Visitor<'de> for OptionVisitor<V> {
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
            fn visit_some<D: serde::Deserializer<'de>>(self, d: D) -> Result<V::Value, D::Error> {
                self.0.visit_some(NumericKeys(d))
            }
        }
        self.0.deserialize_option(OptionVisitor(visitor))
    }
    fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_unit(visitor)
    }
    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, D::Error> {
        self.0.deserialize_unit_struct(name, visitor)
    }
    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, D::Error> {
        struct Newtype<V>(V);
        impl<'de, V: Visitor<'de>> Visitor<'de> for Newtype<V> {
            type Value = V::Value;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.expecting(f)
            }
            fn visit_newtype_struct<D: serde::Deserializer<'de>>(
                self,
                d: D,
            ) -> Result<V::Value, D::Error> {
                self.0.visit_newtype_struct(NumericKeys(d))
            }
        }
        self.0.deserialize_newtype_struct(name, Newtype(visitor))
    }
    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_seq(NumericVisitor(visitor))
    }
    fn deserialize_tuple<V: Visitor<'de>>(
        self,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, D::Error> {
        self.0.deserialize_tuple(len, NumericVisitor(visitor))
    }
    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, D::Error> {
        self.0
            .deserialize_tuple_struct(name, len, NumericVisitor(visitor))
    }
    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_map(NumericVisitor(visitor))
    }
    fn deserialize_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, D::Error> {
        self.0
            .deserialize_struct(name, fields, NumericStructVisitor { inner: visitor })
    }
    fn deserialize_enum<V: Visitor<'de>>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, D::Error> {
        self.0
            .deserialize_enum(name, variants, NumericEnumVisitor(visitor))
    }
    fn deserialize_identifier<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.0
            .deserialize_identifier(NumericIdentifierVisitor(visitor))
    }
    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_ignored_any(visitor)
    }
    fn is_human_readable(&self) -> bool {
        self.0.is_human_readable()
    }
}

/// Wraps visitors so immediate map keys, identifiers, struct field keys, and
/// enum variant ids stay strictly numeric; child seeds and values are wrapped
/// in `NumericKeys` / `NumericSeed` so nesting stays strictly numeric.
struct NumericVisitor<V>(V);

impl<'de, V: Visitor<'de>> Visitor<'de> for NumericVisitor<V> {
    type Value = V::Value;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.expecting(f)
    }
    fn visit_bool<E: de::Error>(self, value: bool) -> Result<V::Value, E> {
        self.0.visit_bool(value)
    }
    fn visit_i8<E: de::Error>(self, value: i8) -> Result<V::Value, E> {
        self.0.visit_i8(value)
    }
    fn visit_i16<E: de::Error>(self, value: i16) -> Result<V::Value, E> {
        self.0.visit_i16(value)
    }
    fn visit_i32<E: de::Error>(self, value: i32) -> Result<V::Value, E> {
        self.0.visit_i32(value)
    }
    fn visit_i64<E: de::Error>(self, value: i64) -> Result<V::Value, E> {
        self.0.visit_i64(value)
    }
    fn visit_i128<E: de::Error>(self, value: i128) -> Result<V::Value, E> {
        self.0.visit_i128(value)
    }
    fn visit_u8<E: de::Error>(self, value: u8) -> Result<V::Value, E> {
        self.0.visit_u8(value)
    }
    fn visit_u16<E: de::Error>(self, value: u16) -> Result<V::Value, E> {
        self.0.visit_u16(value)
    }
    fn visit_u32<E: de::Error>(self, value: u32) -> Result<V::Value, E> {
        self.0.visit_u32(value)
    }
    fn visit_u64<E: de::Error>(self, value: u64) -> Result<V::Value, E> {
        self.0.visit_u64(value)
    }
    fn visit_u128<E: de::Error>(self, value: u128) -> Result<V::Value, E> {
        self.0.visit_u128(value)
    }
    fn visit_f32<E: de::Error>(self, value: f32) -> Result<V::Value, E> {
        self.0.visit_f32(value)
    }
    fn visit_f64<E: de::Error>(self, value: f64) -> Result<V::Value, E> {
        self.0.visit_f64(value)
    }
    fn visit_char<E: de::Error>(self, value: char) -> Result<V::Value, E> {
        self.0.visit_char(value)
    }
    fn visit_str<E: de::Error>(self, value: &str) -> Result<V::Value, E> {
        self.0.visit_str(value)
    }
    fn visit_borrowed_str<E: de::Error>(self, value: &'de str) -> Result<V::Value, E> {
        self.0.visit_borrowed_str(value)
    }
    fn visit_string<E: de::Error>(self, value: String) -> Result<V::Value, E> {
        self.0.visit_string(value)
    }
    fn visit_bytes<E: de::Error>(self, value: &[u8]) -> Result<V::Value, E> {
        self.0.visit_bytes(value)
    }
    fn visit_borrowed_bytes<E: de::Error>(self, value: &'de [u8]) -> Result<V::Value, E> {
        self.0.visit_borrowed_bytes(value)
    }
    fn visit_byte_buf<E: de::Error>(self, value: Vec<u8>) -> Result<V::Value, E> {
        self.0.visit_byte_buf(value)
    }
    fn visit_none<E: de::Error>(self) -> Result<V::Value, E> {
        self.0.visit_none()
    }
    fn visit_unit<E: de::Error>(self) -> Result<V::Value, E> {
        self.0.visit_unit()
    }
    fn visit_some<D: serde::Deserializer<'de>>(self, d: D) -> Result<V::Value, D::Error> {
        self.0.visit_some(NumericKeys(d))
    }
    fn visit_newtype_struct<D: serde::Deserializer<'de>>(self, d: D) -> Result<V::Value, D::Error> {
        self.0.visit_newtype_struct(NumericKeys(d))
    }
    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, a: A) -> Result<V::Value, A::Error> {
        self.0.visit_seq(NumericSeq(a))
    }
    fn visit_map<A: MapAccess<'de>>(self, a: A) -> Result<V::Value, A::Error> {
        self.0.visit_map(NumericMapAccess::new(a))
    }
    fn visit_enum<A: de::EnumAccess<'de>>(self, a: A) -> Result<V::Value, A::Error> {
        self.0.visit_enum(a)
    }
}

/// Strict numeric enum decoding: variant ids and payloads stay numeric and
/// string variant tags are refused.
struct NumericEnumVisitor<V>(V);

impl<'de, V: Visitor<'de>> Visitor<'de> for NumericEnumVisitor<V> {
    type Value = V::Value;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.expecting(f)
    }
    fn visit_enum<A: de::EnumAccess<'de>>(self, a: A) -> Result<V::Value, A::Error> {
        self.0.visit_enum(NumericEnumAccess(a))
    }
    fn visit_str<E: de::Error>(self, _: &str) -> Result<V::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }
    fn visit_borrowed_str<E: de::Error>(self, _: &'de str) -> Result<V::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }
    fn visit_string<E: de::Error>(self, _: String) -> Result<V::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }
}

struct NumericEnumAccess<A>(A);

impl<'de, A: EnumAccess<'de>> EnumAccess<'de> for NumericEnumAccess<A> {
    type Error = A::Error;
    type Variant = NumericVariant<A::Variant>;
    fn variant_seed<T: DeserializeSeed<'de>>(
        self,
        seed: T,
    ) -> Result<(T::Value, Self::Variant), Self::Error> {
        let (variant, access) = self.0.variant_seed(NumericSeed(seed))?;
        Ok((variant, NumericVariant(access)))
    }
}

struct NumericVariant<A>(A);

impl<'de, A: VariantAccess<'de>> VariantAccess<'de> for NumericVariant<A> {
    type Error = A::Error;
    fn unit_variant(self) -> Result<(), Self::Error> {
        self.0.unit_variant()
    }
    fn newtype_variant_seed<T: DeserializeSeed<'de>>(
        self,
        seed: T,
    ) -> Result<T::Value, Self::Error> {
        self.0.newtype_variant_seed(NumericSeed(seed))
    }
    fn tuple_variant<V: Visitor<'de>>(
        self,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.0.tuple_variant(len, NumericVisitor(visitor))
    }
    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.0
            .struct_variant(fields, NumericStructVisitor { inner: visitor })
    }
}

struct NumericSeq<A>(A);
impl<'de, A: serde::de::SeqAccess<'de>> serde::de::SeqAccess<'de> for NumericSeq<A> {
    type Error = A::Error;
    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, A::Error> {
        self.0.next_element_seed(NumericSeed(seed))
    }
    fn size_hint(&self) -> Option<usize> {
        self.0.size_hint()
    }
}

/// Dynamic-map access whose keys and values stay strictly numeric.
pub(crate) struct NumericMapAccess<A>(A);

impl<A> NumericMapAccess<A> {
    pub(crate) fn new(a: A) -> Self {
        Self(a)
    }
}

impl<'de, A: MapAccess<'de>> MapAccess<'de> for NumericMapAccess<A> {
    type Error = A::Error;
    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Self::Error> {
        self.0.next_key_seed(NumericSeed(seed))
    }
    fn next_value_seed<V: DeserializeSeed<'de>>(
        &mut self,
        seed: V,
    ) -> Result<V::Value, Self::Error> {
        self.0.next_value_seed(NumericSeed(seed))
    }
    fn size_hint(&self) -> Option<usize> {
        self.0.size_hint()
    }
}

struct NumericSeed<S>(S);
impl<'de, S: DeserializeSeed<'de>> DeserializeSeed<'de> for NumericSeed<S> {
    type Value = S::Value;
    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        self.0.deserialize(NumericKeys(d))
    }
}

struct NumericStructVisitor<V> {
    inner: V,
}

impl<'de, V: Visitor<'de>> Visitor<'de> for NumericStructVisitor<V> {
    type Value = V::Value;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.expecting(f)
    }
    fn visit_map<A: MapAccess<'de>>(self, a: A) -> Result<V::Value, A::Error> {
        self.inner.visit_map(NumericMapAccess::new(a))
    }
    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, _: A) -> Result<V::Value, A::Error> {
        Err(<A::Error as de::Error>::custom(
            "numeric wire structs must use maps",
        ))
    }
}

struct NumericIdentifierVisitor<V>(V);

impl<'de, V: Visitor<'de>> Visitor<'de> for NumericIdentifierVisitor<V> {
    type Value = V::Value;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.expecting(f)
    }
    fn visit_u8<E: de::Error>(self, value: u8) -> Result<V::Value, E> {
        self.0.visit_u8(value)
    }
    fn visit_u16<E: de::Error>(self, value: u16) -> Result<V::Value, E> {
        self.0.visit_u16(value)
    }
    fn visit_u32<E: de::Error>(self, value: u32) -> Result<V::Value, E> {
        self.0.visit_u32(value)
    }
    fn visit_u64<E: de::Error>(self, value: u64) -> Result<V::Value, E> {
        self.0.visit_u64(value)
    }
    fn visit_u128<E: de::Error>(self, value: u128) -> Result<V::Value, E> {
        self.0.visit_u128(value)
    }
    fn visit_i8<E: de::Error>(self, _: i8) -> Result<V::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }
    fn visit_i16<E: de::Error>(self, _: i16) -> Result<V::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }
    fn visit_i32<E: de::Error>(self, _: i32) -> Result<V::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }
    fn visit_i64<E: de::Error>(self, _: i64) -> Result<V::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }
    fn visit_i128<E: de::Error>(self, _: i128) -> Result<V::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }
    fn visit_str<E: de::Error>(self, _: &str) -> Result<V::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }
    fn visit_borrowed_str<E: de::Error>(self, _: &'de str) -> Result<V::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }
    fn visit_string<E: de::Error>(self, _: String) -> Result<V::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }
    fn visit_bytes<E: de::Error>(self, _: &[u8]) -> Result<V::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }
    fn visit_borrowed_bytes<E: de::Error>(self, _: &'de [u8]) -> Result<V::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }
    fn visit_byte_buf<E: de::Error>(self, _: Vec<u8>) -> Result<V::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }
}

/// Read the next map value as a strictly numeric `T`.
pub(crate) fn next_numeric_value<'de, T: serde::Deserialize<'de>, A: MapAccess<'de>>(
    map: &mut A,
) -> Result<T, A::Error> {
    struct TypeSeed<T>(PhantomData<fn() -> T>);
    impl<'de, T: serde::Deserialize<'de>> DeserializeSeed<'de> for TypeSeed<T> {
        type Value = T;
        fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<T, D::Error> {
            T::deserialize(NumericKeys(d))
        }
    }
    map.next_value_seed(TypeSeed::<T>(PhantomData))
}
