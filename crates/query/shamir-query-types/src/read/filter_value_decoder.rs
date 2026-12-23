//! Deterministic numeric decoding of filter values.

use serde::Deserializer;

use super::FilterValue;

pub(super) fn deserialize_wire<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<FilterValue, D::Error> {
    wire::deserialize(deserializer)
}

mod wire {
    use std::fmt;
    use std::marker::PhantomData;

    use serde::de::{Deserialize, Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
    use serde::Deserializer;

    use super::FilterValue;
    use crate::ops::write::operand::DVal;
    use crate::read::filter::filter_enum::numeric_serde::next_numeric_value;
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
                8 => next_numeric_value::<QueryRefFields, _>(&mut map)
                    .map(|value| FilterValue::QueryRef { reference: value.0 }),
                9 => next_numeric_value::<Single<FnCall>, _>(&mut map)
                    .map(|Single(call)| FilterValue::FnCall { call }),
                10 => next_numeric_value::<Single<FilterExpr>, _>(&mut map)
                    .map(|Single(expr)| FilterValue::Expr { expr }),
                11 => next_numeric_value::<Single<Box<Cond>>, _>(&mut map)
                    .map(|Single(cond)| FilterValue::Cond { cond }),
                12 => next_numeric_value::<Single<BindingSlot>, _>(&mut map)
                    .map(|Single(slot)| FilterValue::Param { slot }),
                13 => next_numeric_value::<Single<crate::read::FieldId>, _>(&mut map)
                    .map(|Single(key)| FilterValue::LiteralKey { key }),
                14 => next_numeric_value::<Single<Row10NavStepsOwned>, _>(&mut map)
                    .map(|Single(Row10NavStepsOwned(steps))| FilterValue::Navigation { steps }),
                15 => next_numeric_value::<Single<DVal>, _>(&mut map).and_then(|Single(value)| {
                    super::super::validate_literal_document(&value)
                        .map(|()| FilterValue::LiteralDocument {
                            value: Box::new(value),
                        })
                        .map_err(A::Error::custom)
                }),
                16 => next_numeric_value::<Single<ReactiveEventFieldWire>, _>(&mut map)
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
