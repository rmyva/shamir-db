//! OrderBy — ORDER BY clause and related types.

use std::fmt;

use serde::de::{Error, MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::read::FieldTarget;
use crate::wire::codec::is_wire_mode;

/// ORDER BY clause
#[derive(Debug, Clone, PartialEq)]
pub struct OrderBy {
    pub items: Vec<OrderByItem>,
}

impl OrderBy {
    pub fn new(items: impl IntoIterator<Item = OrderByItem>) -> Self {
        OrderBy {
            items: items.into_iter().collect(),
        }
    }

    /// Order by single field ascending
    pub fn asc(field: FieldTarget) -> Self {
        OrderBy {
            items: vec![OrderByItem::asc(field)],
        }
    }

    /// Order by single field descending
    pub fn desc(field: FieldTarget) -> Self {
        OrderBy {
            items: vec![OrderByItem::desc(field)],
        }
    }
}

impl Serialize for OrderBy {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !is_wire_mode() {
            return Err(serde::ser::Error::custom(
                "OrderBy requires numeric wire encoding",
            ));
        }
        let mut map = serializer.serialize_map(Some(1))?;
        map.serialize_entry(&0u8, &self.items)?;
        map.end()
    }
}

impl<'de> Deserialize<'de> for OrderBy {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !is_wire_mode() {
            return Err(serde::de::Error::custom(
                "OrderBy requires numeric wire decoding",
            ));
        }
        struct OrderByVisitor;
        impl<'de> Visitor<'de> for OrderByVisitor {
            type Value = OrderBy;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an OrderBy numeric member map")
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                _: A,
            ) -> Result<Self::Value, A::Error> {
                Err(A::Error::custom("OrderBy must be a numeric member map"))
            }

            fn visit_str<E: Error>(self, _: &str) -> Result<Self::Value, E> {
                Err(E::custom("OrderBy must be a numeric member map"))
            }

            fn visit_bytes<E: Error>(self, _: &[u8]) -> Result<Self::Value, E> {
                Err(E::custom("OrderBy must be a numeric member map"))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut items = None;
                while let Some(id) = map.next_key::<OrderByMemberId>()? {
                    match id.0 {
                        0 => {
                            if items.is_some() {
                                return Err(A::Error::custom("duplicate OrderBy member 0"));
                            }
                            items = Some(map.next_value()?);
                        }
                        _ => return Err(A::Error::custom("unknown OrderBy member identifier")),
                    }
                }
                Ok(OrderBy {
                    items: items.ok_or_else(|| A::Error::custom("missing OrderBy member 0"))?,
                })
            }
        }
        deserializer.deserialize_map(OrderByVisitor)
    }
}

/// Single order by item
#[derive(Debug, Clone, PartialEq)]
pub struct OrderByItem {
    pub field: FieldTarget,
    pub direction: OrderDirection,
    pub nulls: Option<NullsOrder>,
}

impl OrderByItem {
    pub fn asc(field: FieldTarget) -> Self {
        OrderByItem {
            field,
            direction: OrderDirection::Asc,
            nulls: None,
        }
    }

    pub fn desc(field: FieldTarget) -> Self {
        OrderByItem {
            field,
            direction: OrderDirection::Desc,
            nulls: None,
        }
    }

    pub fn nulls_first(mut self) -> Self {
        self.nulls = Some(NullsOrder::First);
        self
    }

    pub fn nulls_last(mut self) -> Self {
        self.nulls = Some(NullsOrder::Last);
        self
    }
}

impl Serialize for OrderByItem {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !is_wire_mode() {
            return Err(serde::ser::Error::custom(
                "OrderByItem requires numeric wire encoding",
            ));
        }
        let len = if self.nulls.is_some() { 3 } else { 2 };
        let mut map = serializer.serialize_map(Some(len))?;
        map.serialize_entry(&0u8, &self.field)?;
        map.serialize_entry(&1u8, &self.direction)?;
        if let Some(nulls) = self.nulls {
            map.serialize_entry(&2u8, &nulls)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for OrderByItem {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !is_wire_mode() {
            return Err(serde::de::Error::custom(
                "OrderByItem requires numeric wire decoding",
            ));
        }
        struct ItemVisitor;
        impl<'de> Visitor<'de> for ItemVisitor {
            type Value = OrderByItem;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an OrderByItem numeric member map")
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                _: A,
            ) -> Result<Self::Value, A::Error> {
                Err(A::Error::custom("OrderByItem must be a numeric member map"))
            }

            fn visit_str<E: Error>(self, _: &str) -> Result<Self::Value, E> {
                Err(E::custom("OrderByItem must be a numeric member map"))
            }

            fn visit_bytes<E: Error>(self, _: &[u8]) -> Result<Self::Value, E> {
                Err(E::custom("OrderByItem must be a numeric member map"))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut field_seen = false;
                let mut direction_seen = false;
                let mut nulls_seen = false;
                let mut field = None;
                let mut direction = None;
                let mut nulls = None;
                while let Some(id) = map.next_key::<OrderByMemberId>()? {
                    match id.0 {
                        0 => {
                            if field_seen {
                                return Err(A::Error::custom("duplicate OrderByItem member 0"));
                            }
                            field_seen = true;
                            field = Some(map.next_value::<FieldTarget>()?);
                        }
                        1 => {
                            if direction_seen {
                                return Err(A::Error::custom("duplicate OrderByItem member 1"));
                            }
                            direction_seen = true;
                            direction = Some(map.next_value::<OrderDirection>()?);
                        }
                        2 => {
                            if nulls_seen {
                                return Err(A::Error::custom("duplicate OrderByItem member 2"));
                            }
                            nulls_seen = true;
                            nulls = Some(map.next_value::<NullsOrder>()?);
                        }
                        _ => return Err(A::Error::custom("unknown OrderByItem member identifier")),
                    }
                }
                Ok(OrderByItem {
                    field: field.ok_or_else(|| A::Error::custom("missing OrderByItem member 0"))?,
                    direction: direction
                        .ok_or_else(|| A::Error::custom("missing OrderByItem member 1"))?,
                    nulls,
                })
            }
        }
        deserializer.deserialize_map(ItemVisitor)
    }
}

struct OrderByMemberId(u64);

impl<'de> Deserialize<'de> for OrderByMemberId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct IdVisitor;
        impl Visitor<'_> for IdVisitor {
            type Value = OrderByMemberId;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an unsigned OrderBy member identifier")
            }

            fn visit_u8<E: Error>(self, value: u8) -> Result<Self::Value, E> {
                Ok(OrderByMemberId(u64::from(value)))
            }
            fn visit_u16<E: Error>(self, value: u16) -> Result<Self::Value, E> {
                Ok(OrderByMemberId(u64::from(value)))
            }
            fn visit_u32<E: Error>(self, value: u32) -> Result<Self::Value, E> {
                Ok(OrderByMemberId(u64::from(value)))
            }
            fn visit_u64<E: Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(OrderByMemberId(value))
            }
            fn visit_u128<E: Error>(self, value: u128) -> Result<Self::Value, E> {
                u64::try_from(value)
                    .map(OrderByMemberId)
                    .map_err(|_| E::custom("OrderBy member identifier exceeds u64"))
            }
            fn visit_i8<E: Error>(self, _: i8) -> Result<Self::Value, E> {
                Err(E::custom("OrderBy member identifier must be unsigned"))
            }
            fn visit_i16<E: Error>(self, _: i16) -> Result<Self::Value, E> {
                Err(E::custom("OrderBy member identifier must be unsigned"))
            }
            fn visit_i32<E: Error>(self, _: i32) -> Result<Self::Value, E> {
                Err(E::custom("OrderBy member identifier must be unsigned"))
            }
            fn visit_i64<E: Error>(self, _: i64) -> Result<Self::Value, E> {
                Err(E::custom("OrderBy member identifier must be unsigned"))
            }
            fn visit_i128<E: Error>(self, _: i128) -> Result<Self::Value, E> {
                Err(E::custom("OrderBy member identifier must be unsigned"))
            }
            fn visit_str<E: Error>(self, _: &str) -> Result<Self::Value, E> {
                Err(E::custom("OrderBy member identifier must be numeric"))
            }
            fn visit_bytes<E: Error>(self, _: &[u8]) -> Result<Self::Value, E> {
                Err(E::custom("OrderBy member identifier must be numeric"))
            }
        }
        deserializer.deserialize_identifier(IdVisitor)
    }
}

/// Sort direction
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OrderDirection {
    #[default]
    Asc,
    Desc,
}

impl Serialize for OrderDirection {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(match self {
            Self::Asc => 0,
            Self::Desc => 1,
        })
    }
}

impl<'de> Deserialize<'de> for OrderDirection {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserialize_discriminant(deserializer, "sort direction", |id| match id {
            0 => Some(Self::Asc),
            1 => Some(Self::Desc),
            _ => None,
        })
    }
}

/// NULL ordering
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NullsOrder {
    First,
    Last,
}

impl Serialize for NullsOrder {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(match self {
            Self::First => 0,
            Self::Last => 1,
        })
    }
}

impl<'de> Deserialize<'de> for NullsOrder {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserialize_discriminant(deserializer, "null ordering", |id| match id {
            0 => Some(Self::First),
            1 => Some(Self::Last),
            _ => None,
        })
    }
}

fn deserialize_discriminant<'de, D, T>(
    deserializer: D,
    name: &'static str,
    decode: impl FnOnce(u64) -> Option<T>,
) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
{
    struct DiscriminantVisitor<T, F> {
        name: &'static str,
        decode: F,
        marker: std::marker::PhantomData<T>,
    }
    impl<T, F: FnOnce(u64) -> Option<T>> Visitor<'_> for DiscriminantVisitor<T, F> {
        type Value = T;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(formatter, "an unsigned numeric {} identifier", self.name)
        }

        fn visit_u8<E: Error>(self, value: u8) -> Result<T, E> {
            self.visit_u64(u64::from(value))
        }
        fn visit_u16<E: Error>(self, value: u16) -> Result<T, E> {
            self.visit_u64(u64::from(value))
        }
        fn visit_u32<E: Error>(self, value: u32) -> Result<T, E> {
            self.visit_u64(u64::from(value))
        }
        fn visit_u64<E: Error>(self, value: u64) -> Result<T, E> {
            (self.decode)(value)
                .ok_or_else(|| E::custom(format!("unknown {} identifier", self.name)))
        }
        fn visit_u128<E: Error>(self, value: u128) -> Result<T, E> {
            let value = u64::try_from(value)
                .map_err(|_| E::custom(format!("{} identifier exceeds u64", self.name)))?;
            self.visit_u64(value)
        }
        fn visit_i8<E: Error>(self, _: i8) -> Result<T, E> {
            Err(E::custom(format!(
                "{} identifier must be unsigned",
                self.name
            )))
        }
        fn visit_i16<E: Error>(self, _: i16) -> Result<T, E> {
            Err(E::custom(format!(
                "{} identifier must be unsigned",
                self.name
            )))
        }
        fn visit_i32<E: Error>(self, _: i32) -> Result<T, E> {
            Err(E::custom(format!(
                "{} identifier must be unsigned",
                self.name
            )))
        }
        fn visit_i64<E: Error>(self, _: i64) -> Result<T, E> {
            Err(E::custom(format!(
                "{} identifier must be unsigned",
                self.name
            )))
        }
        fn visit_i128<E: Error>(self, _: i128) -> Result<T, E> {
            Err(E::custom(format!(
                "{} identifier must be unsigned",
                self.name
            )))
        }
        fn visit_str<E: Error>(self, _: &str) -> Result<T, E> {
            Err(E::custom(format!(
                "{} identifier must be numeric",
                self.name
            )))
        }
        fn visit_bytes<E: Error>(self, _: &[u8]) -> Result<T, E> {
            Err(E::custom(format!(
                "{} identifier must be numeric",
                self.name
            )))
        }
    }
    deserializer.deserialize_u8(DiscriminantVisitor {
        name,
        decode,
        marker: std::marker::PhantomData,
    })
}
