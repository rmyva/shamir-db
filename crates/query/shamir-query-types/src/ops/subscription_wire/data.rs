//! Inner subscription data union carried inside a push `data` bin.
//!
//! Wire allocation (report 451 §2): the bin payload is one explicit
//! `SubscriptionData` root — a one-entry unsigned map
//! `{variant: payload}` — with variants **0 = Records**, **1 = Keys**,
//! **2 = ReactiveSuccess** (a bare `BatchResponse`, no DB root) and
//! **3 = ReactiveError** (`{0: error}`). Named pushes stay unwrapped and
//! are discriminated by their string fields; this union avoids trial
//! decoding and costs no DB reply id.
//!
//! Field ids: Records `{0 table, 1 op, 2 key, 3 value?, 4
//! commit_version, 5 source_ordinal, 6 incarnation?}`, Keys `{0, 1, 2, 3
//! commit_version, 4 source_ordinal, 5 incarnation?}` (no value). The
//! `incarnation` is present only when the subscriber asked for it. The
//! op reuses `ChangeOpKind`'s numeric discriminants (`Put = 0`,
//! `Delete = 1`); the named format keeps spelling lower-case
//! `put`/`delete` strings and is NOT produced here. Absent vs *present*
//! nil user value is preserved by member presence: canonical writers
//! omit the id entirely; a present nil decodes to [`DVal::Null`] and
//! is never dropped. `key`/`value` are `DVal` of the
//! event's source repo: `DVal` maps use canonical `FieldId` BIN keys
//! (`K(F)`, smallest 1/2/4/8-byte little-endian encoding), ordinary
//! scalar strings remain plain data, and there is no interning or
//! operand walk. Subscription §16 uses plain `DVal`, NOT the §9
//! executable-write extension (EXT +1) or the §14 `resultValue`
//! reflection extension (EXT +2), so record and key-change `key`/`value`
//! payloads must be literal: no `DVal::Executable` or
//! `DVal::ReflectiveKey` anywhere, checked before serialization and
//! after decode. Snapshot events reuse variants 0/1 with
//! `commit_version` 0.
//!
//! Decoding is strict: unsigned keys only, duplicates and unknown ids
//! refused, and the single inner value must consume the whole bin
//! (trailing bytes and the empty bin are refused).

use serde::de::{self, Deserializer, IgnoredAny, MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};
use std::collections::BTreeSet;
use std::fmt;

use crate::ops::batch::batch_response::BatchResponse;
use crate::ops::subscription_wire::error::SubscriptionWireError;
use crate::ops::write::DVal;
use crate::wire::codec::{wire_decode, wire_encode};

/// Data variant tag: record change (live, replayed or snapshot).
pub const RECORDS_TAG: u64 = 0;
/// Data variant tag: key-only change.
pub const KEYS_TAG: u64 = 1;
/// Data variant tag: reactive Batch/Call success (bare `BatchResponse`).
pub const REACTIVE_SUCCESS_TAG: u64 = 2;
/// Data variant tag: reactive Batch/Call failure.
pub const REACTIVE_ERROR_TAG: u64 = 3;

/// The mutation kind of a subscription data row. Numeric discriminants
/// mirror `shamir_tx::changefeed::ChangeOpKind` (`Put = 0`, `Delete = 1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscriptionDataOp {
    /// Insert or update — Records carry a value.
    Put = 0,
    /// Delete — no value.
    Delete = 1,
}

/// One record-level change inside a `SubscriptionData::Records` payload.
#[derive(Debug, Clone, PartialEq)]
pub struct SubscriptionRecord {
    /// Human-readable table name the change belongs to.
    pub table: String,
    /// The mutation kind.
    pub op: SubscriptionDataOp,
    /// The event repo's storage key as a literal `DVal`: recursive maps
    /// use canonical `FieldId` BIN keys; scalar key values remain
    /// literal data — never re-interpreted.
    pub key: DVal,
    /// New record for [`SubscriptionDataOp::Put`]; `None` only when the
    /// member is ABSENT — a present nil is [`DVal::Null`].
    pub value: Option<DVal>,
    /// Committed version (0 for the initial snapshot cut).
    pub commit_version: u64,
    /// Zero-based source ordinal retained from SubscribeOp.sources.
    pub source_ordinal: u64,
    /// Which table of this name was written; only when the subscription
    /// asked for it.
    pub incarnation: Option<[u8; 16]>,
}

/// One key-level change inside a `SubscriptionData::Keys` payload
/// (no value member).
#[derive(Debug, Clone, PartialEq)]
pub struct SubscriptionKeyRecord {
    /// Human-readable table name the change belongs to.
    pub table: String,
    /// The mutation kind.
    pub op: SubscriptionDataOp,
    /// The event repo's storage key as a literal `DVal`: recursive maps
    /// use canonical `FieldId` BIN keys; scalar key values remain
    /// literal data.
    pub key: DVal,
    /// Committed version (0 for the initial snapshot cut).
    pub commit_version: u64,
    /// Zero-based source ordinal retained from SubscribeOp.sources.
    pub source_ordinal: u64,
    /// Which table of this name was written; only when the subscription
    /// asked for it.
    pub incarnation: Option<[u8; 16]>,
}

/// Reactive Batch/Call failure payload: `{0: WireFault}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReactiveError {
    pub error: crate::wire::WireFault,
}

/// The explicit inner union discriminating the `data` bin payload.
#[derive(Debug, Clone, PartialEq)]
pub enum SubscriptionData {
    /// Record change (variant 0) — live, replayed or snapshot.
    Records(SubscriptionRecord),
    /// Key-only change (variant 1).
    Keys(SubscriptionKeyRecord),
    /// Reactive success (variant 2) — the existing bare `BatchResponse`.
    ReactiveSuccess(Box<BatchResponse>),
    /// Reactive failure (variant 3).
    ReactiveError(ReactiveError),
}

/// A u64 that accepts ONLY unsigned MessagePack markers (positive
/// fixint, uint8/16/32/64). Signed markers (d0..d3) and floats are
/// refused even when the value would fit — field keys, union tags, ids,
/// op tags and commit versions of the whole subscription wire are
/// strictly unsigned (shared by `grant` and `envelope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct StrictU64(pub(super) u64);

impl<'de> Deserialize<'de> for StrictU64 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct UnsignedVisitor;
        impl<'de> Visitor<'de> for UnsignedVisitor {
            type Value = StrictU64;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an unsigned MessagePack integer")
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<StrictU64, E> {
                Ok(StrictU64(v))
            }
        }
        deserializer.deserialize_any(UnsignedVisitor)
    }
}

/// True when a `DVal` stays inside the subscription-§16 literal
/// subset: scalars plus recursive arrays and `FieldId`-keyed maps.
/// Rejects the write-context `Executable` (EXT +1) and `ReflectiveKey`
/// (EXT +2) variants anywhere in the tree; subscription key/value
/// payloads must not emit or accept executable/reflection EXT nodes.
fn is_literal_subscription_dval(value: &DVal) -> bool {
    match value {
        DVal::Null
        | DVal::Bool(_)
        | DVal::Int(_)
        | DVal::Uint(_)
        | DVal::Float(_)
        | DVal::Binary(_)
        | DVal::String(_) => true,
        DVal::Array(items) => items.iter().all(is_literal_subscription_dval),
        DVal::Map(items) => items.values().all(is_literal_subscription_dval),
        DVal::Executable(_) | DVal::ReflectiveKey { .. } => false,
    }
}

fn op_id(op: SubscriptionDataOp) -> u64 {
    match op {
        SubscriptionDataOp::Put => 0,
        SubscriptionDataOp::Delete => 1,
    }
}

fn op_from_id(id: u64) -> Result<SubscriptionDataOp, String> {
    match id {
        0 => Ok(SubscriptionDataOp::Put),
        1 => Ok(SubscriptionDataOp::Delete),
        other => Err(format!("unknown subscription data op tag {other}")),
    }
}

impl Serialize for SubscriptionRecord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let len = 5 + usize::from(self.value.is_some()) + usize::from(self.incarnation.is_some());
        if !is_literal_subscription_dval(&self.key)
            || self
                .value
                .as_ref()
                .is_some_and(|v| !is_literal_subscription_dval(v))
        {
            return Err(serde::ser::Error::custom(
                "subscription record key/value must be literal DVal without executable or reflective nodes",
            ));
        }
        let mut map = serializer.serialize_map(Some(len))?;
        map.serialize_entry(&0u64, &self.table)?;
        map.serialize_entry(&1u64, &op_id(self.op))?;
        map.serialize_entry(&2u64, &self.key)?;
        if let Some(value) = &self.value {
            map.serialize_entry(&3u64, value)?;
        }
        map.serialize_entry(&4u64, &self.commit_version)?;
        map.serialize_entry(&5u64, &self.source_ordinal)?;
        if let Some(incarnation) = &self.incarnation {
            map.serialize_entry(&6u64, incarnation)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for SubscriptionRecord {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(RecordVisitor)
    }
}

struct RecordVisitor;

impl<'de> Visitor<'de> for RecordVisitor {
    type Value = SubscriptionRecord;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a numeric-keyed record change map (ids 0..=6)")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut table: Option<String> = None;
        let mut op: Option<u64> = None;
        let mut key: Option<DVal> = None;
        let mut value: Option<DVal> = None;
        let mut value_present = false;
        let mut commit_version: Option<u64> = None;
        let mut source_ordinal: Option<u64> = None;
        let mut incarnation: Option<[u8; 16]> = None;
        let mut seen = BTreeSet::new();
        while let Some(id) = map.next_key::<StrictU64>()? {
            let id = id.0;
            if !seen.insert(id) {
                return Err(de::Error::custom(format!("duplicate record field id {id}")));
            }
            match id {
                0 => table = Some(map.next_value()?),
                1 => op = Some(map.next_value::<StrictU64>()?.0),
                2 => key = Some(map.next_value()?),
                3 => {
                    value_present = true;
                    value = Some(map.next_value()?);
                }
                4 => commit_version = Some(map.next_value::<StrictU64>()?.0),
                5 => source_ordinal = Some(map.next_value::<StrictU64>()?.0),
                6 => incarnation = Some(map.next_value()?),
                _ => {
                    return Err(de::Error::custom(format!("unknown record field id {id}")));
                }
            }
        }
        let table = table.ok_or_else(|| de::Error::missing_field("table"))?;
        let op = op.ok_or_else(|| de::Error::missing_field("op"))?;
        let key = key.ok_or_else(|| de::Error::missing_field("key"))?;
        let commit_version =
            commit_version.ok_or_else(|| de::Error::missing_field("commit_version"))?;
        let source_ordinal =
            source_ordinal.ok_or_else(|| de::Error::missing_field("source_ordinal"))?;
        let op = op_from_id(op).map_err(de::Error::custom)?;
        if op == SubscriptionDataOp::Delete && value_present {
            return Err(de::Error::custom("a Delete record change carries no value"));
        }
        if !is_literal_subscription_dval(&key)
            || value
                .as_ref()
                .is_some_and(|v| !is_literal_subscription_dval(v))
        {
            return Err(de::Error::custom(
                "subscription record key/value must be literal DVal without executable or reflective nodes",
            ));
        }
        Ok(SubscriptionRecord {
            table,
            op,
            key,
            value,
            commit_version,
            source_ordinal,
            incarnation,
        })
    }

    fn visit_seq<A: de::SeqAccess<'de>>(self, _: A) -> Result<Self::Value, A::Error> {
        Err(de::Error::custom(
            "record change must be a map, not an array",
        ))
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Err(de::Error::custom("record change must be a map"))
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(de::Error::custom("record change must be a map"))
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Err(de::Error::custom("record change must be a map"))
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Err(de::Error::custom("record change must be a map"))
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Err(de::Error::custom("record change must be a map"))
    }

    fn visit_bytes<E: de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
        Err(de::Error::custom("record change must be a map"))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Err(de::Error::custom("record change must be a map"))
    }
}

impl Serialize for SubscriptionKeyRecord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let len = 5 + usize::from(self.incarnation.is_some());
        let mut map = serializer.serialize_map(Some(len))?;
        if !is_literal_subscription_dval(&self.key) {
            return Err(serde::ser::Error::custom(
                "subscription key-change key must be literal DVal without executable or reflective nodes",
            ));
        }
        map.serialize_entry(&0u64, &self.table)?;
        map.serialize_entry(&1u64, &op_id(self.op))?;
        map.serialize_entry(&2u64, &self.key)?;
        map.serialize_entry(&3u64, &self.commit_version)?;
        map.serialize_entry(&4u64, &self.source_ordinal)?;
        if let Some(incarnation) = &self.incarnation {
            map.serialize_entry(&5u64, incarnation)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for SubscriptionKeyRecord {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(KeyRecordVisitor)
    }
}

struct KeyRecordVisitor;

impl<'de> Visitor<'de> for KeyRecordVisitor {
    type Value = SubscriptionKeyRecord;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a numeric-keyed key-change map (ids 0..=5, no value)")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut table: Option<String> = None;
        let mut op: Option<u64> = None;
        let mut key: Option<DVal> = None;
        let mut commit_version: Option<u64> = None;
        let mut source_ordinal: Option<u64> = None;
        let mut incarnation: Option<[u8; 16]> = None;
        let mut seen = BTreeSet::new();
        while let Some(id) = map.next_key::<StrictU64>()? {
            let id = id.0;
            if !seen.insert(id) {
                return Err(de::Error::custom(format!(
                    "duplicate key-change field id {id}"
                )));
            }
            match id {
                0 => table = Some(map.next_value()?),
                1 => op = Some(map.next_value::<StrictU64>()?.0),
                2 => key = Some(map.next_value()?),
                3 => commit_version = Some(map.next_value::<StrictU64>()?.0),
                4 => source_ordinal = Some(map.next_value::<StrictU64>()?.0),
                5 => incarnation = Some(map.next_value()?),
                _ => {
                    return Err(de::Error::custom(format!(
                        "unknown key-change field id {id}"
                    )))
                }
            }
        }
        let table = table.ok_or_else(|| de::Error::missing_field("table"))?;
        let op = op.ok_or_else(|| de::Error::missing_field("op"))?;
        let key = key.ok_or_else(|| de::Error::missing_field("key"))?;
        let commit_version =
            commit_version.ok_or_else(|| de::Error::missing_field("commit_version"))?;
        let source_ordinal =
            source_ordinal.ok_or_else(|| de::Error::missing_field("source_ordinal"))?;
        let op = op_from_id(op).map_err(de::Error::custom)?;
        if !is_literal_subscription_dval(&key) {
            return Err(de::Error::custom(
                "subscription key-change key must be literal DVal without executable or reflective nodes",
            ));
        }
        Ok(SubscriptionKeyRecord {
            table,
            op,
            key,
            commit_version,
            source_ordinal,
            incarnation,
        })
    }

    fn visit_seq<A: de::SeqAccess<'de>>(self, _: A) -> Result<Self::Value, A::Error> {
        Err(de::Error::custom("key change must be a map, not an array"))
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Err(de::Error::custom("key change must be a map"))
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(de::Error::custom("key change must be a map"))
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Err(de::Error::custom("key change must be a map"))
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Err(de::Error::custom("key change must be a map"))
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Err(de::Error::custom("key change must be a map"))
    }

    fn visit_bytes<E: de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
        Err(de::Error::custom("key change must be a map"))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Err(de::Error::custom("key change must be a map"))
    }
}

impl Serialize for SubscriptionData {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(1))?;
        match self {
            Self::Records(record) => map.serialize_entry(&RECORDS_TAG, record)?,
            Self::Keys(record) => map.serialize_entry(&KEYS_TAG, record)?,
            Self::ReactiveSuccess(response) => {
                map.serialize_entry(&REACTIVE_SUCCESS_TAG, response.as_ref())?
            }
            Self::ReactiveError(error) => map.serialize_entry(&REACTIVE_ERROR_TAG, error)?,
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for SubscriptionData {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(SubscriptionDataVisitor)
    }
}

struct SubscriptionDataVisitor;

impl<'de> Visitor<'de> for SubscriptionDataVisitor {
    type Value = SubscriptionData;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a one-entry unsigned data union map (tags 0..=3)")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let Some(tag) = map.next_key::<StrictU64>()? else {
            return Err(de::Error::custom("empty subscription data union map"));
        };
        let value = match tag.0 {
            RECORDS_TAG => Self::Value::Records(map.next_value()?),
            KEYS_TAG => Self::Value::Keys(map.next_value()?),
            REACTIVE_SUCCESS_TAG => Self::Value::ReactiveSuccess(Box::new(map.next_value()?)),
            REACTIVE_ERROR_TAG => Self::Value::ReactiveError(map.next_value()?),
            other => {
                return Err(de::Error::custom(format!(
                    "unknown subscription data union tag {other}"
                )))
            }
        };
        if map.next_key::<IgnoredAny>()?.is_some() {
            return Err(de::Error::custom(
                "subscription data union must contain exactly one entry",
            ));
        }
        Ok(value)
    }

    fn visit_seq<A: de::SeqAccess<'de>>(self, _: A) -> Result<Self::Value, A::Error> {
        Err(de::Error::custom(
            "subscription data must be a map, not an array",
        ))
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Err(de::Error::custom(
            "subscription data must be a one-entry map",
        ))
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(de::Error::custom(
            "subscription data must be a one-entry map",
        ))
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Err(de::Error::custom(
            "subscription data must be a one-entry map",
        ))
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Err(de::Error::custom(
            "subscription data must be a one-entry map",
        ))
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Err(de::Error::custom(
            "subscription data must be a one-entry map",
        ))
    }

    fn visit_bytes<E: de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
        Err(de::Error::custom(
            "subscription data must be a one-entry map",
        ))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Err(de::Error::custom(
            "subscription data must be a one-entry map",
        ))
    }
}

/// Strictly decode one complete `SubscriptionData` root from a push's
/// `data` bin. The empty bin is not a complete payload; trailing bytes
/// are refused.
pub fn decode_subscription_data(bytes: &[u8]) -> Result<SubscriptionData, SubscriptionWireError> {
    if bytes.is_empty() {
        return Err(SubscriptionWireError::EmptyData);
    }
    // Bounded structural preflight (field-id-wire §18 order: walk before
    // typed decode): the raw MessagePack depth walker caps physical
    // container nesting at MAX_RAW_WIRE_DEPTH before `wire_decode`
    // constructs the recursive user `DVal`.
    crate::wire::preflight::raw_cursor::walk_raw_body(bytes)
        .map_err(|e| SubscriptionWireError::Decode(e.to_string()))?;
    wire_decode(bytes).map_err(SubscriptionWireError::from)
}

/// Canonical numeric encoding of a `SubscriptionData` root (the exact
/// bytes that ride inside the push `data` bin).
pub fn encode_subscription_data(data: &SubscriptionData) -> Result<Vec<u8>, SubscriptionWireError> {
    wire_encode(data).map_err(|e| SubscriptionWireError::Encode(e.to_string()))
}
