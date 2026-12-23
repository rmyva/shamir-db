//! Shared numeric-wire helpers for the typed service receipt DTOs.

use std::fmt;

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer};

use crate::wire::codec::external_enum::{
    EXTERNAL_ENUM_INVALID_IDENTIFIER, EXTERNAL_ENUM_INVALID_SHAPE,
};

/// Convert a public DTO to and from its private numeric mirror. Every member
/// keeps the mirror's declaration order and is serialized through the
/// numeric field-index grammar.
macro_rules! numeric_serde_fields {
    ($ty:ty, $module:ident, $mirror:ident, [$($field:ident),* $(,)?]) => {
        impl serde::Serialize for $ty {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let owned: $ty = std::clone::Clone::clone(self);
                let mirror = $module::$mirror {
                    $( $field: owned.$field, )*
                };
                serde::Serialize::serialize(&mirror, serializer)
            }
        }
        impl<'de> serde::Deserialize<'de> for $ty {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let mirror =
                    <$module::$mirror as serde::Deserialize<'de>>::deserialize(deserializer)?;
                Ok(Self {
                    $( $field: mirror.$field, )*
                })
            }
        }
    };
}

pub(crate) use numeric_serde_fields;

/// Serialize and deserialize a unit-only tag enum as one strict unsigned byte.
/// The enum definition stays in source so the dictionary scanner can see it.
macro_rules! numeric_u8_enum {
    ($ty:ident, $($variant:ident => $tag:literal),+ $(,)?) => {
        impl serde::Serialize for $ty {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let tag: u8 = match self {
                    $( $ty::$variant => $tag, )+
                };
                serializer.serialize_u8(tag)
            }
        }
        impl<'de> serde::Deserialize<'de> for $ty {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let tag = <u8 as serde::Deserialize<'de>>::deserialize(deserializer)?;
                match tag {
                    $( $tag => Ok($ty::$variant), )+
                    _ => Err(crate::wire::codec::entry::context_member_error(
                        stringify!($ty),
                        u64::from(tag),
                        None,
                        concat!("unknown ", stringify!($ty), " tag"),
                    )),
                }
            }
        }
    };
}

pub(crate) use numeric_u8_enum;

/// Distinguish omitted from explicitly-nil optional members.
pub(crate) fn deserialize_double_option<'de, T, D>(
    deserializer: D,
) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

/// Strict unsigned byte marker for numeric member keys: accepts any unsigned
/// marker fitting `u8` and rejects signed and string markers outright.
pub(crate) struct StrictU8(pub(crate) u8);

impl<'de> Deserialize<'de> for StrictU8 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StrictU8Visitor;

        impl Visitor<'_> for StrictU8Visitor {
            type Value = StrictU8;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an unsigned integer marker")
            }

            fn visit_u8<E: de::Error>(self, value: u8) -> Result<Self::Value, E> {
                Ok(StrictU8(value))
            }

            fn visit_u16<E: de::Error>(self, value: u16) -> Result<Self::Value, E> {
                u8::try_from(value).map(StrictU8).map_err(|_| {
                    E::custom(format!("unsigned member marker {value} out of u8 range"))
                })
            }

            fn visit_u32<E: de::Error>(self, value: u32) -> Result<Self::Value, E> {
                u8::try_from(value).map(StrictU8).map_err(|_| {
                    E::custom(format!("unsigned member marker {value} out of u8 range"))
                })
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
                u8::try_from(value).map(StrictU8).map_err(|_| {
                    E::custom(format!("unsigned member marker {value} out of u8 range"))
                })
            }

            fn visit_i8<E: de::Error>(self, _: i8) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }

            fn visit_i16<E: de::Error>(self, _: i16) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }

            fn visit_i32<E: de::Error>(self, _: i32) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }

            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }

            fn visit_i128<E: de::Error>(self, _: i128) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }

            fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }

            fn visit_string<E: de::Error>(self, _: String) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }

            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }

            fn visit_f32<E: de::Error>(self, _: f32) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }

            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
        }

        deserializer.deserialize_any(StrictU8Visitor)
    }
}
