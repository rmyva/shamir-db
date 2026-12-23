//! The catalogue-fallback status row.
//!
//! The producer's catalogue fallback is the read-back subscription record
//! itself: it retains key order, omissions and additive recovery keys, and
//! real writers may grow it. A fixed field struct cannot honor that, so
//! [`SeedCatalogueLiveStatus`] carries the raw ordered `QueryValue` map and
//! models the wire contract around it:
//!
//! - The numeric projection maps the modelled keys onto the contract indexes
//!   0–13 (top level), the receipt keys 0–6, the destination pair 0/1 and
//!   the identity pair 0/1, preserving encountered key order. An
//!   unmodelled key, a big/decimal/set leaf, or a nested unmodelled map is
//!   an EXPLICIT encode/decode refusal — a named protocol map is never
//!   hidden inside the numeric variant.

use serde::de::{self, Visitor};
use serde::ser::{SerializeMap, SerializeSeq};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use shamir_types::types::common::new_map_wc;
use shamir_types::types::value::QueryValue;

use crate::wire::codec::external_enum::{
    EXTERNAL_ENUM_INVALID_IDENTIFIER, EXTERNAL_ENUM_INVALID_SHAPE,
};

/// One level of the modelled catalogue key tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldTable {
    /// Top-level record keys (contract indexes 0–13).
    Top,
    /// Seed-receipt keys (indexes 0–6).
    Receipt,
    /// One destination entry (`db`/`repo`, indexes 0/1).
    Destination,
    /// One identity pair (`lineage_id`/`history_epoch`, indexes 0/1).
    Identity,
}

impl FieldTable {
    fn keys(self) -> &'static [&'static str] {
        match self {
            FieldTable::Top => &[
                "name",
                "upstream",
                "publication",
                "profile",
                "binding_version",
                "binding_generation",
                "binding_destinations",
                "state",
                "seed_receipt",
                "resync_from_receipt",
                "quarantined",
                "last_terminal_reason",
                "status_message",
                "seed_resume_validated",
            ],
            FieldTable::Receipt => &[
                "artifact_digest",
                "source_db",
                "source_repo",
                "source_identity",
                "schema_digest",
                "source_version",
                "local_baseline",
            ],
            FieldTable::Destination => &["db", "repo"],
            FieldTable::Identity => &["lineage_id", "history_epoch"],
        }
    }

    /// The table of a mapped CHILD member, if the key at `index` maps into
    /// one; `None` leaves the member a scalar/list-of-scalars leaf.
    fn child(self, index: u64) -> Option<Self> {
        match (self, index) {
            (FieldTable::Top, 6) => Some(FieldTable::Destination),
            (FieldTable::Top, 8 | 9) => Some(FieldTable::Receipt),
            (FieldTable::Receipt, 3) => Some(FieldTable::Identity),
            _ => None,
        }
    }

    fn index_of(self, key: &str) -> Option<u64> {
        self.keys()
            .iter()
            .position(|candidate| *candidate == key)
            .map(|position| position as u64)
    }

    fn name_of(self, index: u64) -> Option<&'static str> {
        self.keys().get(index as usize).copied()
    }
}

/// One catalogue-fallback row: the raw ordered subscription record.
#[derive(Debug, Clone, PartialEq)]
pub struct SeedCatalogueLiveStatus {
    fields: QueryValue,
}

impl SeedCatalogueLiveStatus {
    /// Wrap a record map. Returns `None` when `fields` is not a map or
    /// carries an unmodelled key: the numeric projection must stay
    /// representable, and the row must never silently grow unmodelled
    /// protocol keys.
    pub fn from_record(fields: QueryValue) -> Option<Self> {
        let QueryValue::Map(map) = &fields else {
            return None;
        };
        if map
            .keys()
            .any(|key| FieldTable::Top.index_of(key).is_none())
        {
            return None;
        }
        Some(Self { fields })
    }

    /// The raw ordered record map.
    pub fn fields(&self) -> &QueryValue {
        &self.fields
    }

    /// Borrow one record field by its field name.
    pub fn get(&self, key: &str) -> Option<&QueryValue> {
        self.fields.get(key)
    }
}

impl Serialize for SeedCatalogueLiveStatus {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        project_entries(&self.fields, FieldTable::Top)
            .map_err(serde::ser::Error::custom)?
            .serialize(serializer)
    }
}

/// The numeric projection tree: contract-index maps around verified leaf
/// values. Built by `project_entries`, serialized as plain msgpack.
enum Proj<'a> {
    Leaf(&'a QueryValue),
    List(Vec<Proj<'a>>),
    Map(Vec<(u64, Proj<'a>)>),
}

impl Serialize for Proj<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Proj::Leaf(value) => value.serialize(serializer),
            Proj::List(items) => {
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    seq.serialize_element(item)?;
                }
                seq.end()
            }
            Proj::Map(entries) => {
                let mut map = serializer.serialize_map(Some(entries.len()))?;
                for (index, value) in entries {
                    map.serialize_entry(index, value)?;
                }
                map.end()
            }
        }
    }
}

/// Leaf passthrough: scalar shapes only — a nested named map at a leaf
/// position would hide a protocol map inside the numeric variant.
fn project_leaf(value: &QueryValue) -> Result<Proj<'_>, String> {
    match value {
        QueryValue::Null
        | QueryValue::Bool(_)
        | QueryValue::Int(_)
        | QueryValue::F64(_)
        | QueryValue::Str(_)
        | QueryValue::Bin(_) => Ok(Proj::Leaf(value)),
        QueryValue::List(items) => items
            .iter()
            .map(project_leaf)
            .collect::<Result<Vec<_>, String>>()
            .map(Proj::List),
        QueryValue::Big(_) | QueryValue::Dec(_) | QueryValue::Set(_) | QueryValue::Map(_) => Err(
            format!("catalogue numeric projection cannot represent a {value:?} leaf"),
        ),
    }
}

fn project_entries<'a>(value: &'a QueryValue, table: FieldTable) -> Result<Proj<'a>, String> {
    let QueryValue::Map(map) = value else {
        return Err(format!(
            "catalogue numeric projection expected a record map, got {value:?}"
        ));
    };
    let mut entries = Vec::with_capacity(map.len());
    for (key, item) in map {
        let Some(index) = table.index_of(key) else {
            return Err(format!(
                "catalogue numeric projection has no contract index for key {key:?}; \
                 the record is unrepresentable in the numeric form"
            ));
        };
        let projected = match table.child(index) {
            Some(FieldTable::Destination) => match item {
                QueryValue::List(items) => Proj::List(
                    items
                        .iter()
                        .map(|element| project_entries(element, FieldTable::Destination))
                        .collect::<Result<Vec<_>, String>>()?,
                ),
                other => {
                    return Err(format!(
                        "catalogue numeric projection expected a list under {key:?}, got {other:?}"
                    ))
                }
            },
            Some(inner) => project_entries(item, inner)?,
            None => project_leaf(item)?,
        };
        entries.push((index, projected));
    }
    Ok(Proj::Map(entries))
}

impl<'de> Deserialize<'de> for SeedCatalogueLiveStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawNum::deserialize(deserializer)?;
        raw_entries_to_value(&raw, FieldTable::Top)
            .map(|fields| Self { fields })
            .map_err(de::Error::custom)
    }
}

/// Numeric-mode raw value: msgpack scalars, arrays and index-keyed maps.
#[derive(Debug, Clone)]
enum RawNum {
    Null,
    Bool(bool),
    Int(i64),
    Uint(u64),
    F64(f64),
    Str(String),
    List(Vec<RawNum>),
    Map(Vec<(u64, RawNum)>),
}

impl<'de> Deserialize<'de> for RawNum {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(RawNumVisitor)
    }
}

struct RawNumVisitor;

impl<'de> Visitor<'de> for RawNumVisitor {
    type Value = RawNum;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a numeric catalogue value (scalar, array or index-keyed map)")
    }

    fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut entries = Vec::with_capacity(map.size_hint().unwrap_or(0));
        while let Some(RawIndex(index)) = map.next_key::<RawIndex>()? {
            let value = map.next_value::<RawNum>()?;
            entries.push((index, value));
        }
        Ok(RawNum::Map(entries))
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<Self::Value, E> {
        Ok(RawNum::Bool(value))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
        Ok(RawNum::Int(value))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
        Ok(RawNum::Uint(value))
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Self::Value, E> {
        Ok(RawNum::F64(value))
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
        Ok(RawNum::Str(value.to_owned()))
    }

    fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
        Ok(RawNum::Str(value))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(RawNum::Null)
    }

    fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(RawNum::Null)
    }

    fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element::<RawNum>()? {
            items.push(item);
        }
        Ok(RawNum::List(items))
    }
}

/// Strict unsigned map-key identifier of the numeric form.
struct RawIndex(u64);

impl<'de> Deserialize<'de> for RawIndex {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(RawIndexVisitor)
    }
}

struct RawIndexVisitor;

impl<'de> Visitor<'de> for RawIndexVisitor {
    type Value = RawIndex;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("an unsigned contract index")
    }

    fn visit_u8<E: de::Error>(self, value: u8) -> Result<Self::Value, E> {
        Ok(RawIndex(u64::from(value)))
    }

    fn visit_u16<E: de::Error>(self, value: u16) -> Result<Self::Value, E> {
        Ok(RawIndex(u64::from(value)))
    }

    fn visit_u32<E: de::Error>(self, value: u32) -> Result<Self::Value, E> {
        Ok(RawIndex(u64::from(value)))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
        Ok(RawIndex(value))
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_borrowed_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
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

fn raw_num_to_value(raw: RawNum) -> Result<QueryValue, String> {
    Ok(match raw {
        RawNum::Null => QueryValue::Null,
        RawNum::Bool(value) => QueryValue::Bool(value),
        RawNum::Int(value) => QueryValue::Int(value),
        // Above i64::MAX the numeric form carries the exact u64; the
        // projection keeps it exact as a big-integer leaf.
        RawNum::Uint(value) if value > i64::MAX as u64 => {
            QueryValue::Big(num_bigint::BigInt::from(value))
        }
        RawNum::Uint(value) => QueryValue::Int(value as i64),
        RawNum::F64(value) => QueryValue::F64(value),
        RawNum::Str(value) => QueryValue::Str(value),
        RawNum::List(items) => QueryValue::List(
            items
                .into_iter()
                .map(raw_num_to_value)
                .collect::<Result<Vec<_>, String>>()?,
        ),
        RawNum::Map(_) => {
            return Err(
                "catalogue numeric projection found an unmapped nested index map".to_owned(),
            )
        }
    })
}

fn raw_entries_to_value(raw: &RawNum, table: FieldTable) -> Result<QueryValue, String> {
    let RawNum::Map(entries) = raw else {
        return Err(format!(
            "catalogue numeric projection expected a record map, got {raw:?}"
        ));
    };
    let mut fields = new_map_wc(entries.len());
    for (index, item) in entries {
        let Some(name) = table.name_of(*index) else {
            return Err(format!(
                "catalogue numeric projection has no modelled key for index {index}"
            ));
        };
        let value = match table.child(*index) {
            Some(FieldTable::Destination) => match item {
                RawNum::List(items) => QueryValue::List(
                    items
                        .iter()
                        .map(|element| raw_entries_to_value(element, FieldTable::Destination))
                        .collect::<Result<Vec<_>, String>>()?,
                ),
                other => {
                    return Err(format!(
                        "catalogue numeric projection expected a list under index {index}, \
                         got {other:?}"
                    ));
                }
            },
            Some(inner) => raw_entries_to_value(item, inner)?,
            None => raw_num_to_value(item.clone())?,
        };
        fields.insert(name.to_owned(), value);
    }
    Ok(QueryValue::Map(fields))
}
