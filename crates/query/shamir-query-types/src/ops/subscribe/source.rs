use serde::de::{self, MapAccess, Visitor};
use serde::ser::{SerializeMap, SerializeSeq, Serializer};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeSet;
use std::fmt;

use crate::filter::Filter;
use crate::TableRef;

use super::event_mask::EventMask;

struct SourceMemberId(u64);

struct SourceMemberIdVisitor;

impl<'de> Visitor<'de> for SourceMemberIdVisitor {
    type Value = SourceMemberId;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an unsigned integer identifier")
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
        Ok(SourceMemberId(value))
    }

    fn visit_u128<E: de::Error>(self, value: u128) -> Result<Self::Value, E> {
        u64::try_from(value)
            .map(SourceMemberId)
            .map_err(|_| E::custom("unknown SubscriptionSource member"))
    }

    fn visit_i8<E: de::Error>(self, _: i8) -> Result<Self::Value, E> {
        Err(E::custom("StrictIds: identifier rejected: signed marker"))
    }
    fn visit_i16<E: de::Error>(self, _: i16) -> Result<Self::Value, E> {
        Err(E::custom("StrictIds: identifier rejected: signed marker"))
    }
    fn visit_i32<E: de::Error>(self, _: i32) -> Result<Self::Value, E> {
        Err(E::custom("StrictIds: identifier rejected: signed marker"))
    }
    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(E::custom("StrictIds: identifier rejected: signed marker"))
    }
    fn visit_i128<E: de::Error>(self, _: i128) -> Result<Self::Value, E> {
        Err(E::custom("StrictIds: identifier rejected: signed marker"))
    }
    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Err(E::custom("StrictIds: identifier rejected: string"))
    }
    fn visit_borrowed_str<E: de::Error>(self, _: &'de str) -> Result<Self::Value, E> {
        Err(E::custom("StrictIds: identifier rejected: string"))
    }
    fn visit_string<E: de::Error>(self, _: String) -> Result<Self::Value, E> {
        Err(E::custom("StrictIds: identifier rejected: string"))
    }
    fn visit_bytes<E: de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
        Err(E::custom("StrictIds: identifier rejected: bytes"))
    }
    fn visit_borrowed_bytes<E: de::Error>(self, _: &'de [u8]) -> Result<Self::Value, E> {
        Err(E::custom("StrictIds: identifier rejected: bytes"))
    }
    fn visit_byte_buf<E: de::Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
        Err(E::custom("StrictIds: identifier rejected: bytes"))
    }
}

impl<'de> Deserialize<'de> for SourceMemberId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(SourceMemberIdVisitor)
    }
}

/// A single table source for a subscription.
#[derive(Debug, Clone, PartialEq)]
pub struct SubscriptionSource {
    pub table: TableRef,
    pub filter: Option<Filter>,
    pub events: EventMask,
}

impl Serialize for SubscriptionSource {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2 + usize::from(self.filter.is_some())))?;
        map.serialize_entry(&0u64, &self.table)?;
        map.serialize_entry(&2u64, &self.events)?;
        if let Some(filter) = &self.filter {
            map.serialize_entry(&4u64, filter)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for SubscriptionSource {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SourceVisitor;

        impl<'de> Visitor<'de> for SourceVisitor {
            type Value = SubscriptionSource;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a numeric SubscriptionSource map")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let (mut table, mut events, mut filter) = (None, None, None);
                let mut seen = BTreeSet::new();
                while let Some(key) = map.next_key::<SourceMemberId>()? {
                    let key = key.0;
                    if !seen.insert(key) {
                        return Err(de::Error::custom("duplicate SubscriptionSource member"));
                    }
                    match key {
                        0 => table = Some(map.next_value()?),
                        2 => events = Some(map.next_value()?),
                        4 => filter = Some(map.next_value()?),
                        1 | 3 => {
                            return Err(de::Error::custom(
                                "SubscriptionSource member is forbidden",
                            ));
                        }
                        _ => return Err(de::Error::custom("unknown SubscriptionSource member")),
                    }
                }
                Ok(SubscriptionSource {
                    table: table.ok_or_else(|| de::Error::missing_field("table"))?,
                    filter,
                    events: events.unwrap_or_default(),
                })
            }
        }

        deserializer.deserialize_map(SourceVisitor)
    }
}

/// Numeric wire adapter for `SubscribeOp::subscribe` (no `NumericValue`
/// wrapper, breaking monomorphization recursion on the batch cycle).
pub(crate) struct SubscriptionSourcesWire<'a>(pub(crate) &'a [SubscriptionSource]);

impl Serialize for SubscriptionSourcesWire<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for source in self.0 {
            seq.serialize_element(&SubscriptionSourceWire(source))?;
        }
        seq.end()
    }
}

struct SubscriptionSourceWire<'a>(&'a SubscriptionSource);

struct EventsWire<'a>(&'a EventMask);

impl Serialize for EventsWire<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u32(match self.0 {
            EventMask::All => 0,
            EventMask::Put => 1,
            EventMask::Delete => 2,
        })
    }
}

impl Serialize for SubscriptionSourceWire<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let len = 2 + usize::from(self.0.filter.is_some());
        let mut map = serializer.serialize_map(Some(len))?;
        map.serialize_entry(&0u64, &self.0.table)?;
        map.serialize_entry(&2u64, &EventsWire(&self.0.events))?;
        if let Some(filter) = &self.0.filter {
            map.serialize_entry(&4u64, filter)?;
        }
        map.end()
    }
}
