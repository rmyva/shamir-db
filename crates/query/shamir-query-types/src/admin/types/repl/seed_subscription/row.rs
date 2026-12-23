//! The status row variant: repository row or catalogue fallback.
//!
//! Wire contract: rows are externally tagged AT THE POINT THAT GENERATED
//! THEM — `{0: repository fields}` / `{1: catalogue fields}`, never
//! positional, never selected by looking for `repo` in a generic map.

use std::fmt;

use serde::de::{self, IgnoredAny, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::catalogue_row::SeedCatalogueLiveStatus;
use super::repository_row::SeedRepositoryLiveStatus;
use crate::wire::codec::external_enum::{
    EXTERNAL_ENUM_INVALID_IDENTIFIER, EXTERNAL_ENUM_INVALID_SHAPE, EXTERNAL_ENUM_MULTIPLE_ENTRIES,
};

/// One row of the live replication-status envelope.
#[derive(Debug, Clone, PartialEq)]
pub enum SeedStatusRow {
    /// Enriched repository row (numeric tag 0). Boxed: the 23-field row is
    /// far larger than the catalogue record and the wire form is unchanged
    /// (serde passes through the box transparently).
    Repository(Box<SeedRepositoryLiveStatus>),
    /// Catalogue fallback row (numeric tag 1).
    Catalogue(SeedCatalogueLiveStatus),
}

impl Serialize for SeedStatusRow {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(1))?;
        match self {
            SeedStatusRow::Repository(fields) => {
                map.serialize_entry(&0u64, fields)?;
            }
            SeedStatusRow::Catalogue(fields) => {
                map.serialize_entry(&1u64, fields)?;
            }
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for SeedStatusRow {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(SeedStatusRowVisitor)
    }
}

struct SeedStatusRowVisitor;

impl<'de> Visitor<'de> for SeedStatusRowVisitor {
    type Value = SeedStatusRow;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a one-entry unsigned status-row tag map")
    }

    fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let Some(tag) = map.next_key::<SeedRowTag>()? else {
            return Err(de::Error::custom(EXTERNAL_ENUM_INVALID_SHAPE));
        };
        let row = match tag {
            SeedRowTag::Repository => {
                SeedStatusRow::Repository(Box::new(map.next_value::<SeedRepositoryLiveStatus>()?))
            }
            SeedRowTag::Catalogue => {
                SeedStatusRow::Catalogue(map.next_value::<SeedCatalogueLiveStatus>()?)
            }
        };
        if map.next_key::<IgnoredAny>()?.is_some() {
            return Err(de::Error::custom(EXTERNAL_ENUM_MULTIPLE_ENTRIES));
        }
        Ok(row)
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_string<E: de::Error>(self, _: String) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_seq<A: de::SeqAccess<'de>>(self, _: A) -> Result<Self::Value, A::Error> {
        Err(de::Error::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }
}

/// Strict unsigned row tag: 0 repository, 1 catalogue.
enum SeedRowTag {
    Repository,
    Catalogue,
}

impl<'de> Deserialize<'de> for SeedRowTag {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(SeedRowTagVisitor)
    }
}

struct SeedRowTagVisitor;

impl<'de> Visitor<'de> for SeedRowTagVisitor {
    type Value = SeedRowTag;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an unsigned status-row tag (0 or 1)")
    }

    fn visit_u8<E: de::Error>(self, id: u8) -> Result<Self::Value, E> {
        self.visit_id(u64::from(id))
    }

    fn visit_u16<E: de::Error>(self, id: u16) -> Result<Self::Value, E> {
        self.visit_id(u64::from(id))
    }

    fn visit_u32<E: de::Error>(self, id: u32) -> Result<Self::Value, E> {
        self.visit_id(u64::from(id))
    }

    fn visit_u64<E: de::Error>(self, id: u64) -> Result<Self::Value, E> {
        self.visit_id(id)
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_borrowed_str<E: de::Error>(self, _: &'de str) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_string<E: de::Error>(self, _: String) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }
}

impl SeedRowTagVisitor {
    fn visit_id<E: de::Error>(self, id: u64) -> Result<SeedRowTag, E> {
        match id {
            0 => Ok(SeedRowTag::Repository),
            1 => Ok(SeedRowTag::Catalogue),
            _ => Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER)),
        }
    }
}
