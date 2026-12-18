//! Deterministic decoding of filter values and marker maps.

use std::fmt;

use serde::de::{Error, MapAccess, SeqAccess, Visitor};
use serde::Deserializer;

use super::FilterValue;

pub(super) fn deserialize_named<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<FilterValue, D::Error> {
    deserializer.deserialize_any(FilterValueVisitor)
}

pub(super) fn deserialize_wire<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<FilterValue, D::Error> {
    wire::deserialize(deserializer)
}

struct FilterValueVisitor;

impl<'de> Visitor<'de> for FilterValueVisitor {
    type Value = FilterValue;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a filter value")
    }

    fn visit_unit<E: Error>(self) -> Result<Self::Value, E> {
        Ok(FilterValue::Null)
    }

    // The previous untagged derive accepted both nil callbacks as `Null`.
    fn visit_none<E: Error>(self) -> Result<Self::Value, E> {
        Ok(FilterValue::Null)
    }

    fn visit_bool<E: Error>(self, value: bool) -> Result<Self::Value, E> {
        Ok(FilterValue::Bool(value))
    }

    fn visit_i64<E: Error>(self, value: i64) -> Result<Self::Value, E> {
        Ok(FilterValue::Int(value))
    }

    fn visit_u64<E: Error>(self, value: u64) -> Result<Self::Value, E> {
        i64::try_from(value)
            .map(FilterValue::Int)
            .map_err(|_| E::custom("unsigned filter integer exceeds signed 64-bit range"))
    }

    fn visit_f64<E: Error>(self, value: f64) -> Result<Self::Value, E> {
        Ok(FilterValue::Float(value))
    }

    fn visit_f32<E: Error>(self, value: f32) -> Result<Self::Value, E> {
        Ok(FilterValue::Float(f64::from(value)))
    }

    fn visit_str<E: Error>(self, value: &str) -> Result<Self::Value, E> {
        Ok(FilterValue::String(value.to_owned()))
    }

    fn visit_string<E: Error>(self, value: String) -> Result<Self::Value, E> {
        Ok(FilterValue::String(value))
    }

    fn visit_bytes<E: Error>(self, value: &[u8]) -> Result<Self::Value, E> {
        Ok(FilterValue::Binary(value.to_vec()))
    }

    fn visit_byte_buf<E: Error>(self, value: Vec<u8>) -> Result<Self::Value, E> {
        Ok(FilterValue::Binary(value))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut values = Vec::new();
        while let Some(value) = seq.next_element()? {
            values.push(value);
        }
        Ok(FilterValue::Array(values))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut marker: Option<(&str, FilterValue)> = None;
        while let Some(key) = map.next_key::<String>()? {
            let name = match key.as_str() {
                "$ref" => return Err(A::Error::custom("named field references are not supported")),
                "$query" => return Err(A::Error::custom("named query references are local-only")),
                "$fn" => "$fn",
                "$expr" => "$expr",
                "$cond" => "$cond",
                "$param" => {
                    return Err(A::Error::custom(
                        "named parameter references are local-only",
                    ));
                }
                _ => return Err(A::Error::custom(format!("unexpected key {key}"))),
            };
            if let Some((previous, _)) = &marker {
                return Err(A::Error::custom(format!(
                    "conflicting keys {previous} and {name}"
                )));
            }
            let value = match name {
                "$fn" => map.next_value().map(|call| FilterValue::FnCall { call }),
                "$expr" => map.next_value().map(|expr| FilterValue::Expr { expr }),
                "$cond" => map.next_value().map(|cond| FilterValue::Cond { cond }),
                _ => return Err(A::Error::custom("invalid discriminator")),
            }
            .map_err(|e| A::Error::custom(format!("invalid {name}: {e}")))?;
            marker = Some((name, value));
        }
        match marker {
            Some((_, value)) => Ok(value),
            None => Err(A::Error::custom("missing filter value discriminator")),
        }
    }
}

mod wire {
    use std::fmt;
    use std::marker::PhantomData;

    use serde::de::{Deserialize, Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
    use serde::Deserializer;

    use super::FilterValue;
    use crate::ops::write::operand::DVal;
    use crate::read::filter::filter_enum::Row10NavStepsOwned;
    use crate::read::filter::filter_value::ReactiveEventField;
    use crate::read::filter::{Cond, FilterExpr, FnCall};
    use crate::read::{BindingSlot, FieldTarget, RefStep};
    use crate::wire::codec::external_enum::{
        EXTERNAL_ENUM_INVALID_IDENTIFIER, EXTERNAL_ENUM_INVALID_SHAPE,
        EXTERNAL_ENUM_MULTIPLE_ENTRIES,
    };

    struct Id(u64);

    impl<'de> Deserialize<'de> for Id {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct IdVisitor;
            impl<'de> Visitor<'de> for IdVisitor {
                type Value = Id;

                fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                    formatter.write_str("an unsigned wire identifier")
                }

                fn visit_u8<E: Error>(self, value: u8) -> Result<Self::Value, E> {
                    Ok(Id(u64::from(value)))
                }
                fn visit_u16<E: Error>(self, value: u16) -> Result<Self::Value, E> {
                    Ok(Id(u64::from(value)))
                }
                fn visit_u32<E: Error>(self, value: u32) -> Result<Self::Value, E> {
                    Ok(Id(u64::from(value)))
                }
                fn visit_u64<E: Error>(self, value: u64) -> Result<Self::Value, E> {
                    Ok(Id(value))
                }
                fn visit_i8<E: Error>(self, _: i8) -> Result<Self::Value, E> {
                    Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
                fn visit_i16<E: Error>(self, _: i16) -> Result<Self::Value, E> {
                    Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
                fn visit_i32<E: Error>(self, _: i32) -> Result<Self::Value, E> {
                    Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
                fn visit_i64<E: Error>(self, _: i64) -> Result<Self::Value, E> {
                    Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
                fn visit_i128<E: Error>(self, _: i128) -> Result<Self::Value, E> {
                    Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
                fn visit_u128<E: Error>(self, value: u128) -> Result<Self::Value, E> {
                    u64::try_from(value)
                        .map(Id)
                        .map_err(|_| E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
                fn visit_str<E: Error>(self, _: &str) -> Result<Self::Value, E> {
                    Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
                fn visit_borrowed_str<E: Error>(self, _: &'de str) -> Result<Self::Value, E> {
                    Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
                fn visit_string<E: Error>(self, _: String) -> Result<Self::Value, E> {
                    Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
                fn visit_bytes<E: Error>(self, _: &[u8]) -> Result<Self::Value, E> {
                    Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
                fn visit_borrowed_bytes<E: Error>(self, _: &'de [u8]) -> Result<Self::Value, E> {
                    Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
                fn visit_byte_buf<E: Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
                    Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
            }
            deserializer.deserialize_identifier(IdVisitor)
        }
    }

    struct SingleTarget(FieldTarget);

    impl<'de> Deserialize<'de> for SingleTarget {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct SingleTargetVisitor;

            impl<'de> Visitor<'de> for SingleTargetVisitor {
                type Value = SingleTarget;

                fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                    formatter.write_str("a one-field indexed map containing target")
                }

                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                    match map.next_key::<Id>()? {
                        Some(Id(0)) => {
                            let target = map.next_value()?;
                            if map.next_key::<IgnoredAny>()?.is_some() {
                                return Err(A::Error::custom(EXTERNAL_ENUM_MULTIPLE_ENTRIES));
                            }
                            Ok(SingleTarget(target))
                        }
                        Some(_) => Err(A::Error::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER)),
                        None => Err(A::Error::missing_field("value")),
                    }
                }

                fn visit_bytes<E: Error>(self, _: &[u8]) -> Result<Self::Value, E> {
                    Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
                }
                fn visit_borrowed_bytes<E: Error>(self, _: &'de [u8]) -> Result<Self::Value, E> {
                    Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
                }
                fn visit_byte_buf<E: Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
                    Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
                }

                fn visit_seq<A: SeqAccess<'de>>(self, _: A) -> Result<Self::Value, A::Error> {
                    Err(A::Error::custom(EXTERNAL_ENUM_INVALID_SHAPE))
                }
            }

            deserializer.deserialize_struct("FilterValuePayload", &["value"], SingleTargetVisitor)
        }
    }

    struct Single<T>(T);

    impl<'de, T: Deserialize<'de>> Deserialize<'de> for Single<T> {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct SingleVisitor<T>(PhantomData<T>);
            impl<'de, T: Deserialize<'de>> Visitor<'de> for SingleVisitor<T> {
                type Value = Single<T>;

                fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                    formatter.write_str("a one-field indexed map")
                }

                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                    let mut value = None;
                    while let Some(Id(id)) = map.next_key()? {
                        if id == 0 {
                            if value.is_some() {
                                return Err(A::Error::duplicate_field("value"));
                            }
                            value = Some(map.next_value()?);
                        } else {
                            return Err(A::Error::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER));
                        }
                    }
                    value
                        .map(Single)
                        .ok_or_else(|| A::Error::missing_field("value"))
                }

                fn visit_seq<A: SeqAccess<'de>>(self, _: A) -> Result<Self::Value, A::Error> {
                    Err(A::Error::custom(EXTERNAL_ENUM_INVALID_SHAPE))
                }
            }
            deserializer.deserialize_struct(
                "FilterValuePayload",
                &["value"],
                SingleVisitor(PhantomData),
            )
        }
    }

    struct QueryRefFields(RefStep);

    impl<'de> Deserialize<'de> for QueryRefFields {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            RefStep::deserialize(deserializer).map(Self)
        }
    }

    struct ReactiveEventFieldWire(ReactiveEventField);

    impl<'de> Deserialize<'de> for ReactiveEventFieldWire {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct ReactiveEventFieldVisitor;

            impl<'de> Visitor<'de> for ReactiveEventFieldVisitor {
                type Value = ReactiveEventFieldWire;

                fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                    formatter.write_str("an unsigned reactive event field index in 0..=3")
                }

                fn visit_u8<E: Error>(self, value: u8) -> Result<Self::Value, E> {
                    ReactiveEventField::from_index(u64::from(value))
                        .map(ReactiveEventFieldWire)
                        .ok_or_else(|| E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
                fn visit_u16<E: Error>(self, value: u16) -> Result<Self::Value, E> {
                    ReactiveEventField::from_index(u64::from(value))
                        .map(ReactiveEventFieldWire)
                        .ok_or_else(|| E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
                fn visit_u32<E: Error>(self, value: u32) -> Result<Self::Value, E> {
                    ReactiveEventField::from_index(u64::from(value))
                        .map(ReactiveEventFieldWire)
                        .ok_or_else(|| E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
                fn visit_u64<E: Error>(self, value: u64) -> Result<Self::Value, E> {
                    ReactiveEventField::from_index(value)
                        .map(ReactiveEventFieldWire)
                        .ok_or_else(|| E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
                fn visit_i8<E: Error>(self, _: i8) -> Result<Self::Value, E> {
                    Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
                fn visit_i16<E: Error>(self, _: i16) -> Result<Self::Value, E> {
                    Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
                fn visit_i32<E: Error>(self, _: i32) -> Result<Self::Value, E> {
                    Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
                fn visit_i64<E: Error>(self, _: i64) -> Result<Self::Value, E> {
                    Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
                fn visit_i128<E: Error>(self, _: i128) -> Result<Self::Value, E> {
                    Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
                fn visit_u128<E: Error>(self, value: u128) -> Result<Self::Value, E> {
                    u64::try_from(value)
                        .ok()
                        .and_then(ReactiveEventField::from_index)
                        .map(ReactiveEventFieldWire)
                        .ok_or_else(|| E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
                fn visit_str<E: Error>(self, _: &str) -> Result<Self::Value, E> {
                    Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
                fn visit_borrowed_str<E: Error>(self, _: &'de str) -> Result<Self::Value, E> {
                    Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
                fn visit_string<E: Error>(self, _: String) -> Result<Self::Value, E> {
                    Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
                fn visit_bytes<E: Error>(self, _: &[u8]) -> Result<Self::Value, E> {
                    Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
                fn visit_borrowed_bytes<E: Error>(self, _: &'de [u8]) -> Result<Self::Value, E> {
                    Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
                fn visit_byte_buf<E: Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
                    Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                }
            }

            deserializer.deserialize_any(ReactiveEventFieldVisitor)
        }
    }

    struct BinaryBytes(Vec<u8>);

    impl<'de> Deserialize<'de> for BinaryBytes {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct BytesVisitor;
            impl<'de> Visitor<'de> for BytesVisitor {
                type Value = BinaryBytes;

                fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                    formatter.write_str("a MessagePack binary value")
                }

                fn visit_bytes<E: Error>(self, value: &[u8]) -> Result<Self::Value, E> {
                    Ok(BinaryBytes(value.to_vec()))
                }
                fn visit_borrowed_bytes<E: Error>(
                    self,
                    value: &'de [u8],
                ) -> Result<Self::Value, E> {
                    Ok(BinaryBytes(value.to_vec()))
                }
                fn visit_byte_buf<E: Error>(self, value: Vec<u8>) -> Result<Self::Value, E> {
                    Ok(BinaryBytes(value))
                }
            }
            deserializer.deserialize_bytes(BytesVisitor)
        }
    }

    struct WireVisitor;

    impl WireVisitor {
        fn unit<E: Error>(self, id: u64) -> Result<FilterValue, E> {
            if id == 0 {
                Ok(FilterValue::Null)
            } else if id <= 16 {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            } else {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
        }

        fn invalid_shape<E: Error>(&self) -> E {
            E::custom(EXTERNAL_ENUM_INVALID_SHAPE)
        }
    }

    impl<'de> Visitor<'de> for WireVisitor {
        type Value = FilterValue;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an unsigned unit id or a one-entry enum map")
        }

        fn visit_u8<E: Error>(self, id: u8) -> Result<Self::Value, E> {
            self.unit(u64::from(id))
        }
        fn visit_u16<E: Error>(self, id: u16) -> Result<Self::Value, E> {
            self.unit(u64::from(id))
        }
        fn visit_u32<E: Error>(self, id: u32) -> Result<Self::Value, E> {
            self.unit(u64::from(id))
        }
        fn visit_u64<E: Error>(self, id: u64) -> Result<Self::Value, E> {
            self.unit(id)
        }
        fn visit_u128<E: Error>(self, id: u128) -> Result<Self::Value, E> {
            if id <= 16 {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            } else {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
        }
        fn visit_i8<E: Error>(self, _: i8) -> Result<Self::Value, E> {
            Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
        }
        fn visit_i16<E: Error>(self, _: i16) -> Result<Self::Value, E> {
            Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
        }
        fn visit_i32<E: Error>(self, _: i32) -> Result<Self::Value, E> {
            Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
        }
        fn visit_i64<E: Error>(self, _: i64) -> Result<Self::Value, E> {
            Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
        }
        fn visit_i128<E: Error>(self, _: i128) -> Result<Self::Value, E> {
            Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let id = map
                .next_key::<Id>()?
                .ok_or_else(|| A::Error::custom(EXTERNAL_ENUM_INVALID_SHAPE))?
                .0;
            if id == 0 {
                return Err(A::Error::custom(EXTERNAL_ENUM_INVALID_SHAPE));
            }
            let value = match id {
                1 => map.next_value().map(FilterValue::Bool),
                2 => map.next_value().map(FilterValue::Int),
                3 => map.next_value().map(FilterValue::Float),
                4 => map
                    .next_value::<BinaryBytes>()
                    .map(|bytes| FilterValue::Binary(bytes.0)),
                5 => map.next_value().map(FilterValue::String),
                6 => map.next_value().map(FilterValue::Array),
                7 => map
                    .next_value::<SingleTarget>()
                    .map(|SingleTarget(path)| FilterValue::FieldRef { path }),
                8 => map
                    .next_value::<QueryRefFields>()
                    .map(|value| FilterValue::QueryRef { reference: value.0 }),
                9 => map
                    .next_value::<Single<FnCall>>()
                    .map(|Single(call)| FilterValue::FnCall { call }),
                10 => map
                    .next_value::<Single<FilterExpr>>()
                    .map(|Single(expr)| FilterValue::Expr { expr }),
                11 => map
                    .next_value::<Single<Box<Cond>>>()
                    .map(|Single(cond)| FilterValue::Cond { cond }),
                12 => map
                    .next_value::<Single<BindingSlot>>()
                    .map(|Single(slot)| FilterValue::Param { slot }),
                13 => map
                    .next_value::<Single<crate::read::FieldId>>()
                    .map(|Single(key)| FilterValue::LiteralKey { key }),
                14 => map
                    .next_value::<Single<Row10NavStepsOwned>>()
                    .map(|Single(Row10NavStepsOwned(steps))| FilterValue::Navigation { steps }),
                15 => map.next_value::<Single<DVal>>().and_then(|Single(value)| {
                    super::super::validate_literal_document(&value)
                        .map(|()| FilterValue::LiteralDocument {
                            value: Box::new(value),
                        })
                        .map_err(A::Error::custom)
                }),
                16 => map
                    .next_value::<Single<ReactiveEventFieldWire>>()
                    .map(|Single(ReactiveEventFieldWire(field))| FilterValue::Reactive { field }),
                _ => return Err(A::Error::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER)),
            }?;
            if map.next_key::<IgnoredAny>()?.is_some() {
                return Err(A::Error::custom(EXTERNAL_ENUM_MULTIPLE_ENTRIES));
            }
            Ok(value)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, _: A) -> Result<Self::Value, A::Error> {
            Err(self.invalid_shape())
        }
        fn visit_bool<E: Error>(self, _: bool) -> Result<Self::Value, E> {
            Err(self.invalid_shape())
        }
        fn visit_f32<E: Error>(self, _: f32) -> Result<Self::Value, E> {
            Err(self.invalid_shape())
        }
        fn visit_f64<E: Error>(self, _: f64) -> Result<Self::Value, E> {
            Err(self.invalid_shape())
        }
        fn visit_char<E: Error>(self, _: char) -> Result<Self::Value, E> {
            Err(self.invalid_shape())
        }
        fn visit_str<E: Error>(self, _: &str) -> Result<Self::Value, E> {
            Err(self.invalid_shape())
        }
        fn visit_borrowed_str<E: Error>(self, _: &'de str) -> Result<Self::Value, E> {
            Err(self.invalid_shape())
        }
        fn visit_string<E: Error>(self, _: String) -> Result<Self::Value, E> {
            Err(self.invalid_shape())
        }
        fn visit_bytes<E: Error>(self, _: &[u8]) -> Result<Self::Value, E> {
            Err(self.invalid_shape())
        }
        fn visit_borrowed_bytes<E: Error>(self, _: &'de [u8]) -> Result<Self::Value, E> {
            Err(self.invalid_shape())
        }
        fn visit_byte_buf<E: Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
            Err(self.invalid_shape())
        }
        fn visit_unit<E: Error>(self) -> Result<Self::Value, E> {
            Err(self.invalid_shape())
        }
        fn visit_none<E: Error>(self) -> Result<Self::Value, E> {
            Err(self.invalid_shape())
        }
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<FilterValue, D::Error> {
        deserializer.deserialize_any(WireVisitor)
    }
}
