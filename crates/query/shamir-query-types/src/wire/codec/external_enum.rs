pub const EXTERNAL_ENUM_INVALID_IDENTIFIER: &str = "EXTERNAL_ENUM_INVALID_IDENTIFIER";
pub const EXTERNAL_ENUM_MULTIPLE_ENTRIES: &str = "EXTERNAL_ENUM_MULTIPLE_ENTRIES";
pub const EXTERNAL_ENUM_INVALID_SHAPE: &str = "EXTERNAL_ENUM_INVALID_SHAPE";

/// Declares a numeric externally tagged mirror of an existing source enum.
///
/// The generated traits consume the serializer and deserializer passed to them. Wire bytes are
/// processed through `wire_encode` and `wire_decode`, which add strict identifier checks.
#[macro_export]
macro_rules! external_enum {
    ($source:ident => $wire:ident { $($variant:ident = $id:literal $(($payload:ty))?),+ $(,)? }) => {
        #[derive(Debug, Clone, PartialEq)]
        pub enum $wire { $($variant $(($payload))?),+ }

        impl From<$source> for $wire {
            fn from(value: $source) -> Self {
                match value {
                    $( $source::$variant $( ( $crate::external_enum!(@bind payload, $payload) ) )?
                        => $wire::$variant $( ( $crate::external_enum!(@bind payload, $payload) ) )?, )+
                }
            }
        }

        impl From<$wire> for $source {
            fn from(value: $wire) -> Self {
                match value {
                    $( $wire::$variant $( ( $crate::external_enum!(@bind payload, $payload) ) )?
                        => $source::$variant $( ( $crate::external_enum!(@bind payload, $payload) ) )?, )+
                }
            }
        }

        impl serde::Serialize for $wire {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                match self {
                    $( $wire::$variant $( ( $crate::external_enum!(@bind payload, $payload) ) )?
                        => $crate::external_enum!(@serialize serializer, $id, payload $(, $payload)?), )+
                }
            }
        }

        impl<'de> serde::Deserialize<'de> for $wire {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                struct IdSeed;
                impl<'de> serde::de::DeserializeSeed<'de> for IdSeed {
                    type Value = u64;
                    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<u64, D::Error> {
                        struct IdVisitor;
                        impl<'de> serde::de::Visitor<'de> for IdVisitor {
                            type Value = u64;
                            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                                f.write_str("an unsigned wire identifier")
                            }
                            fn visit_u8<E: serde::de::Error>(self, v: u8) -> Result<u64, E> { Ok(u64::from(v)) }
                            fn visit_u16<E: serde::de::Error>(self, v: u16) -> Result<u64, E> { Ok(u64::from(v)) }
                            fn visit_u32<E: serde::de::Error>(self, v: u32) -> Result<u64, E> { Ok(u64::from(v)) }
                            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<u64, E> { Ok(v) }
                        }
                        serde::Deserializer::deserialize_identifier(d, IdVisitor)
                    }
                }
                struct EnumVisitor;
                impl EnumVisitor {
                    fn unit<E: serde::de::Error>(self, id: u64) -> Result<$wire, E> {
                        match id {
                            $( $id => $crate::external_enum!(@unit $wire, $variant $(, $payload)?), )+
                            _ => Err(E::custom($crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER)),
                        }
                    }
                    fn invalid<E: serde::de::Error>(&self, text: &'static str) -> E {
                        E::custom(text)
                    }
                }
                impl<'de> serde::de::Visitor<'de> for EnumVisitor {
                    type Value = $wire;
                    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                        f.write_str("an unsigned unit id or a one-entry enum map")
                    }
                    fn visit_u8<E: serde::de::Error>(self, id: u8) -> Result<$wire, E> { self.unit(u64::from(id)) }
                    fn visit_u16<E: serde::de::Error>(self, id: u16) -> Result<$wire, E> { self.unit(u64::from(id)) }
                    fn visit_u32<E: serde::de::Error>(self, id: u32) -> Result<$wire, E> { self.unit(u64::from(id)) }
                    fn visit_u64<E: serde::de::Error>(self, id: u64) -> Result<$wire, E> { self.unit(id) }
                    fn visit_i8<E: serde::de::Error>(self, _: i8) -> Result<$wire, E> { Err(self.invalid($crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER)) }
                    fn visit_i16<E: serde::de::Error>(self, _: i16) -> Result<$wire, E> { Err(self.invalid($crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER)) }
                    fn visit_i32<E: serde::de::Error>(self, _: i32) -> Result<$wire, E> { Err(self.invalid($crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER)) }
                    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<$wire, E> { Err(self.invalid($crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER)) }
                    fn visit_i128<E: serde::de::Error>(self, _: i128) -> Result<$wire, E> { Err(self.invalid($crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER)) }
                    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<$wire, A::Error> {
                        let id = map.next_key_seed(IdSeed)?
                            .ok_or_else(|| <A::Error as serde::de::Error>::custom($crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE))?;
                        let value = match id {
                            $( $id => $crate::external_enum!(@read map, $wire, $variant $(, $payload)?), )+
                            _ => return Err(<A::Error as serde::de::Error>::custom($crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER)),
                        }?;
                        if map.next_key::<serde::de::IgnoredAny>()?.is_some() {
                            return Err(<A::Error as serde::de::Error>::custom($crate::wire::codec::external_enum::EXTERNAL_ENUM_MULTIPLE_ENTRIES));
                        }
                        Ok(value)
                    }
                    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, _: A) -> Result<$wire, A::Error> {
                        Err(<A::Error as serde::de::Error>::custom($crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE))
                    }
                    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<$wire, E> { Err(self.invalid($crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE)) }
                    fn visit_f32<E: serde::de::Error>(self, _: f32) -> Result<$wire, E> { Err(self.invalid($crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE)) }
                    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<$wire, E> { Err(self.invalid($crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE)) }
                    fn visit_char<E: serde::de::Error>(self, _: char) -> Result<$wire, E> { Err(self.invalid($crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE)) }
                    fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<$wire, E> { Err(self.invalid($crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE)) }
                    fn visit_borrowed_str<E: serde::de::Error>(self, _: &'de str) -> Result<$wire, E> { Err(self.invalid($crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE)) }
                    fn visit_string<E: serde::de::Error>(self, _: String) -> Result<$wire, E> { Err(self.invalid($crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE)) }
                    fn visit_bytes<E: serde::de::Error>(self, _: &[u8]) -> Result<$wire, E> { Err(self.invalid($crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE)) }
                    fn visit_borrowed_bytes<E: serde::de::Error>(self, _: &'de [u8]) -> Result<$wire, E> { Err(self.invalid($crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE)) }
                    fn visit_byte_buf<E: serde::de::Error>(self, _: Vec<u8>) -> Result<$wire, E> { Err(self.invalid($crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE)) }
                    fn visit_unit<E: serde::de::Error>(self) -> Result<$wire, E> { Err(self.invalid($crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE)) }
                    fn visit_none<E: serde::de::Error>(self) -> Result<$wire, E> { Err(self.invalid($crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE)) }
                }
                serde::Deserializer::deserialize_any(deserializer, EnumVisitor)
            }
        }
    };
    (@bind $binding:ident, $payload:ty) => { $binding };
    (@serialize $serializer:ident, $id:literal, $binding:ident) => {
        serde::Serializer::serialize_u64($serializer, $id as u64)
    };
    (@serialize $serializer:ident, $id:literal, $binding:ident, $payload:ty) => {{
        let mut map = serde::Serializer::serialize_map($serializer, Some(1))?;
        serde::ser::SerializeMap::serialize_entry(&mut map, &($id as u64), $binding)?;
        serde::ser::SerializeMap::end(map)
    }};
    (@unit $wire:ident, $variant:ident) => { Ok($wire::$variant) };
    (@unit $wire:ident, $variant:ident, $payload:ty) => {
        Err(serde::de::Error::custom($crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE))
    };
    (@read $map:ident, $wire:ident, $variant:ident) => {
        $map.next_value::<()>().map(|()| $wire::$variant)
    };
    (@read $map:ident, $wire:ident, $variant:ident, $payload:ty) => {
        $map.next_value::<$payload>().map($wire::$variant)
    };
}

pub use crate::external_enum;
