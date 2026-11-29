/// Declares a wire-only externally tagged mirror of an existing internally tagged source enum.
///
/// `external_enum!(Source => Wire { Unit = 10, Payload = 70 (PayloadType) })` generates `Wire`
/// (one variant per entry, numeric id after `=`), the conversions to and from `Source`, a
/// `Serialize` through the indexed adapter and `Wire::decode_strict`, a streaming decoder.
/// A unit variant is a bare unsigned integer (the one-entry map `{id: nil}` is accepted too);
/// a payload variant is the one-entry map `{id: payload}`. Identifiers are unsigned-only.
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
                        => $crate::external_enum!(@serialize serializer, $id $(, payload, $payload)?), )+
                }
            }
        }

        impl $wire {
            /// Streaming strict decode: unsigned identifiers only, no buffering of the value.
            pub fn decode_strict(
                bytes: &[u8],
            ) -> Result<Self, $crate::wire::codec::strict_ids::StrictIdsError<rmp_serde::decode::Error>> {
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
                            fn visit_u8<E: serde::de::Error>(self, v: u8) -> Result<u64, E> {
                                Ok(u64::from(v))
                            }
                            fn visit_u16<E: serde::de::Error>(self, v: u16) -> Result<u64, E> {
                                Ok(u64::from(v))
                            }
                            fn visit_u32<E: serde::de::Error>(self, v: u32) -> Result<u64, E> {
                                Ok(u64::from(v))
                            }
                            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<u64, E> {
                                Ok(v)
                            }
                        }
                        serde::Deserializer::deserialize_any(d, IdVisitor)
                    }
                }
                struct EnumVisitor;
                impl EnumVisitor {
                    fn unit<E: serde::de::Error>(self, id: u64) -> Result<$wire, E> {
                        match id {
                            $( $id => $crate::external_enum!(@unit $wire, $variant $(, $payload)?), )+
                            _ => Err(E::custom("EXTERNAL_ENUM_UNKNOWN_IDENTIFIER")),
                        }
                    }
                }
                impl<'de> serde::de::Visitor<'de> for EnumVisitor {
                    type Value = $wire;
                    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                        f.write_str("an unsigned unit id or a one-entry enum map")
                    }
                    fn visit_u8<E: serde::de::Error>(self, id: u8) -> Result<$wire, E> {
                        self.unit(u64::from(id))
                    }
                    fn visit_u16<E: serde::de::Error>(self, id: u16) -> Result<$wire, E> {
                        self.unit(u64::from(id))
                    }
                    fn visit_u32<E: serde::de::Error>(self, id: u32) -> Result<$wire, E> {
                        self.unit(u64::from(id))
                    }
                    fn visit_u64<E: serde::de::Error>(self, id: u64) -> Result<$wire, E> {
                        self.unit(id)
                    }
                    fn visit_i8<E: serde::de::Error>(self, _: i8) -> Result<$wire, E> {
                        Err(E::custom("EXTERNAL_ENUM_INVALID_IDENTIFIER"))
                    }
                    fn visit_i16<E: serde::de::Error>(self, _: i16) -> Result<$wire, E> {
                        Err(E::custom("EXTERNAL_ENUM_INVALID_IDENTIFIER"))
                    }
                    fn visit_i32<E: serde::de::Error>(self, _: i32) -> Result<$wire, E> {
                        Err(E::custom("EXTERNAL_ENUM_INVALID_IDENTIFIER"))
                    }
                    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<$wire, E> {
                        Err(E::custom("EXTERNAL_ENUM_INVALID_IDENTIFIER"))
                    }
                    fn visit_i128<E: serde::de::Error>(self, _: i128) -> Result<$wire, E> {
                        Err(E::custom("EXTERNAL_ENUM_INVALID_IDENTIFIER"))
                    }
                    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<$wire, E> {
                        Err(E::custom("EXTERNAL_ENUM_INVALID_SHAPE"))
                    }
                    fn visit_f32<E: serde::de::Error>(self, _: f32) -> Result<$wire, E> {
                        Err(E::custom("EXTERNAL_ENUM_INVALID_SHAPE"))
                    }
                    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<$wire, E> {
                        Err(E::custom("EXTERNAL_ENUM_INVALID_SHAPE"))
                    }
                    fn visit_char<E: serde::de::Error>(self, _: char) -> Result<$wire, E> {
                        Err(E::custom("EXTERNAL_ENUM_INVALID_SHAPE"))
                    }
                    fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<$wire, E> {
                        Err(E::custom("EXTERNAL_ENUM_INVALID_SHAPE"))
                    }
                    fn visit_borrowed_str<E: serde::de::Error>(self, _: &'de str) -> Result<$wire, E> {
                        Err(E::custom("EXTERNAL_ENUM_INVALID_SHAPE"))
                    }
                    fn visit_string<E: serde::de::Error>(self, _: String) -> Result<$wire, E> {
                        Err(E::custom("EXTERNAL_ENUM_INVALID_SHAPE"))
                    }
                    fn visit_bytes<E: serde::de::Error>(self, _: &[u8]) -> Result<$wire, E> {
                        Err(E::custom("EXTERNAL_ENUM_INVALID_SHAPE"))
                    }
                    fn visit_borrowed_bytes<E: serde::de::Error>(self, _: &'de [u8]) -> Result<$wire, E> {
                        Err(E::custom("EXTERNAL_ENUM_INVALID_SHAPE"))
                    }
                    fn visit_byte_buf<E: serde::de::Error>(self, _: Vec<u8>) -> Result<$wire, E> {
                        Err(E::custom("EXTERNAL_ENUM_INVALID_SHAPE"))
                    }
                    fn visit_unit<E: serde::de::Error>(self) -> Result<$wire, E> {
                        Err(E::custom("EXTERNAL_ENUM_INVALID_SHAPE"))
                    }
                    fn visit_none<E: serde::de::Error>(self) -> Result<$wire, E> {
                        Err(E::custom("EXTERNAL_ENUM_INVALID_SHAPE"))
                    }
                    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, _: A) -> Result<$wire, A::Error> {
                        Err(<A::Error as serde::de::Error>::custom("EXTERNAL_ENUM_INVALID_SHAPE"))
                    }
                    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<$wire, A::Error> {
                        let id = map
                            .next_key_seed(IdSeed)
                            .map_err(|_| <A::Error as serde::de::Error>::custom("EXTERNAL_ENUM_INVALID_IDENTIFIER"))?
                            .ok_or_else(|| <A::Error as serde::de::Error>::custom("EXTERNAL_ENUM_INVALID_SHAPE"))?;
                        let value = match id {
                            $( $id => $crate::external_enum!(@read map, $wire, $variant $(, $payload)?), )+
                            _ => return Err(<A::Error as serde::de::Error>::custom("EXTERNAL_ENUM_UNKNOWN_IDENTIFIER")),
                        }?;
                        if map.next_key::<serde::de::IgnoredAny>()?.is_some() {
                            return Err(<A::Error as serde::de::Error>::custom("EXTERNAL_ENUM_MULTIPLE_ENTRIES"));
                        }
                        Ok(value)
                    }
                }
                let mut deserializer = rmp_serde::Deserializer::new(std::io::Cursor::new(bytes));
                serde::Deserializer::deserialize_any(&mut deserializer, EnumVisitor).map_err(|error| {
                    let message = error.to_string();
                    if message.contains("EXTERNAL_ENUM_INVALID_IDENTIFIER")
                        || message.contains("EXTERNAL_ENUM_UNKNOWN_IDENTIFIER")
                    {
                        $crate::wire::codec::strict_ids::StrictIdsError::InvalidIdentifier
                    } else if message.contains("EXTERNAL_ENUM_MULTIPLE_ENTRIES") {
                        $crate::wire::codec::strict_ids::StrictIdsError::MultipleEntries
                    } else if message.contains("EXTERNAL_ENUM_INVALID_SHAPE") {
                        $crate::wire::codec::strict_ids::StrictIdsError::InvalidShape
                    } else {
                        $crate::wire::codec::strict_ids::StrictIdsError::Decode(error)
                    }
                })
            }
        }
    };
    // Expands to the binding identifier (as a pattern or as an expression) of a payload variant.
    (@bind $binding:ident, $payload:ty) => { $binding };
    (@serialize $serializer:ident, $id:literal) => {
        serde::Serializer::serialize_u64($serializer, $id as u64)
    };
    (@serialize $serializer:ident, $id:literal, $binding:ident, $payload:ty) => {{
        struct IndexedPayload<'a, T: ?Sized>(&'a T);
        impl<T: serde::Serialize + ?Sized> serde::Serialize for IndexedPayload<'_, T> {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serde::Serialize::serialize(
                    self.0,
                    $crate::wire::codec::indexed_keys::IndexedKeys(serializer),
                )
            }
        }
        let mut map = serde::Serializer::serialize_map($serializer, Some(1))?;
        serde::ser::SerializeMap::serialize_entry(&mut map, &($id as u64), &IndexedPayload($binding))?;
        serde::ser::SerializeMap::end(map)
    }};
    (@unit $wire:ident, $variant:ident) => { Ok($wire::$variant) };
    (@unit $wire:ident, $variant:ident, $payload:ty) => {
        Err(E::custom("EXTERNAL_ENUM_INVALID_SHAPE"))
    };
    (@read $map:ident, $wire:ident, $variant:ident) => {
        $map.next_value::<()>().map(|()| $wire::$variant)
    };
    (@read $map:ident, $wire:ident, $variant:ident, $payload:ty) => {{
        struct PayloadSeed;
        impl<'de> serde::de::DeserializeSeed<'de> for PayloadSeed {
            type Value = $payload;
            fn deserialize<D: serde::Deserializer<'de>>(
                self,
                deserializer: D,
            ) -> Result<Self::Value, D::Error> {
                <$payload as serde::Deserialize>::deserialize(
                    $crate::wire::codec::strict_ids::StrictIds::new(deserializer),
                )
            }
        }
        $map.next_value_seed(PayloadSeed).map($wire::$variant)
    }};
}

pub use crate::external_enum;
