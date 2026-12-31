//! [`ChangesSinceResponse`] — typed decode of the `changes_since` admin
//! response payload.

use std::fmt;

use serde::de::{self, Deserializer, IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Serialize};
use shamir_types::access::Actor;
use shamir_types::types::common::TMap;
use shamir_types::types::value::QueryValue;

use super::event::ChangesSinceEvent;
use super::record_change::{ChangeOpKind, ChangesSinceRecordChange};

/// Typed response of the `changes_since` admin op (temporal T4).
///
/// Mirrors the payload `ShamirDb::handle_changes_since` emits. `gap_at` is
/// the CF-1 re-sync marker (`None` = no gap). `visible_through` is the
/// settled prefix W sampled BEFORE the journal read (VIS-4c) — omitted by
/// older servers when the repo gate is not initialized, hence absent
/// members decode as `None` so payloads from older servers still decode.
///
/// u64 PRECISION: this DTO decodes u64 positions exactly, in every form the
/// `QueryValue` round-trip produces (msgpack uint/int, or the decimal
/// string an earlier server sent for values above `i64::MAX`). NOTE: the
/// server currently SAMPLES and CASTS these positions through `i64`
/// (`admin_retention.rs`), so values above `i64::MAX` are not producible
/// by the server today — the lossless decode is a client-side guarantee,
/// not an end-to-end wire property yet.
///
/// SEMANTICS: this is a settlement sample, NOT a coverage certificate.
/// An empty `events` list is not proof that a pending write aborted or
/// vanished — journal confirmation may lag `visible_through`. Events stay
/// subject to the cursor/limit/gaps/retention. Do NOT advance your event
/// cursor to `visible_through` from this field alone; `WaitForVisibility`
/// remains the primary reconciliation operation, and `gap_at` / retention
/// truncation still require resynchronisation.
///
/// The decode half is hand-written (#2618): unknown members are skipped and
/// a repeated member, known or unknown, is refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChangesSinceResponse {
    /// Echoed cursor: events carry `commit_version` strictly greater.
    #[serde(deserialize_with = "super::u64_wire::deserialize")]
    pub changes_since: u64,
    /// Journal events after the cursor (bounded by the op's `limit`).
    pub events: Vec<ChangesSinceEvent>,
    /// First missing journal version (re-sync marker); `None` = no gap.
    #[serde(default, deserialize_with = "super::u64_wire::deserialize_option")]
    pub gap_at: Option<u64>,
    /// Sampled settled prefix W at read time; absent on older servers.
    #[serde(
        default,
        deserialize_with = "super::u64_wire::deserialize_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub visible_through: Option<u64>,
    /// Durable repository lineage as 32 lowercase hexadecimal characters; absent on older servers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lineage_id: Option<String>,
    /// Durable repository history epoch; absent on old servers.
    #[serde(
        default,
        deserialize_with = "super::u64_wire::deserialize_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub history_epoch: Option<u64>,
}

/// One response map key: a known member (by name or declaration id) or an
/// unknown member (named or numeric).
enum ResponseKey {
    ChangesSince,
    Events,
    GapAt,
    VisibleThrough,
    LineageId,
    HistoryEpoch,
    UnknownId(u64),
    UnknownName(String),
}

impl<'de> Deserialize<'de> for ResponseKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct KeyVisitor;

        impl<'de> Visitor<'de> for KeyVisitor {
            type Value = ResponseKey;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a member name or unsigned member id")
            }

            fn visit_u64<E: de::Error>(self, id: u64) -> Result<Self::Value, E> {
                Ok(match id {
                    0 => ResponseKey::ChangesSince,
                    1 => ResponseKey::Events,
                    2 => ResponseKey::GapAt,
                    3 => ResponseKey::VisibleThrough,
                    4 => ResponseKey::LineageId,
                    5 => ResponseKey::HistoryEpoch,
                    other => ResponseKey::UnknownId(other),
                })
            }

            fn visit_str<E: de::Error>(self, name: &str) -> Result<Self::Value, E> {
                Ok(match name {
                    "changes_since" => ResponseKey::ChangesSince,
                    "events" => ResponseKey::Events,
                    "gap_at" => ResponseKey::GapAt,
                    "visible_through" => ResponseKey::VisibleThrough,
                    "lineage_id" => ResponseKey::LineageId,
                    "history_epoch" => ResponseKey::HistoryEpoch,
                    other => ResponseKey::UnknownName(other.to_owned()),
                })
            }
        }

        deserializer.deserialize_any(KeyVisitor)
    }
}

/// Seed reusing the lossless u64 adapter (`u64` as msgpack uint/int or a
/// decimal string).
struct U64Wire;

impl<'de> de::DeserializeSeed<'de> for U64Wire {
    type Value = u64;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<u64, D::Error> {
        super::u64_wire::deserialize(deserializer)
    }
}

/// Seed reusing the lossless optional-u64 adapter.
struct OptionalU64Wire;

impl<'de> de::DeserializeSeed<'de> for OptionalU64Wire {
    type Value = Option<u64>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Option<u64>, D::Error> {
        super::u64_wire::deserialize_option(deserializer)
    }
}

impl<'de> Deserialize<'de> for ChangesSinceResponse {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ResponseVisitor;

        impl<'de> Visitor<'de> for ResponseVisitor {
            type Value = ChangesSinceResponse;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("the changes_since response map")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut changes_since = None;
                let mut events = None;
                let mut gap_at = None;
                let mut visible_through = None;
                let mut lineage_id = None;
                let mut history_epoch = None;
                // Unconditional seen-set (#2618): a repeated member is
                // refused, known or unknown; an UNKNOWN member's whole value
                // is drained with IgnoredAny and skipped (success replies
                // only gain optional members).
                let mut seen_ids: std::collections::BTreeSet<u64> =
                    std::collections::BTreeSet::new();
                let mut seen_names: std::collections::BTreeSet<String> =
                    std::collections::BTreeSet::new();
                while let Some(key) = map.next_key::<ResponseKey>()? {
                    match key {
                        ResponseKey::ChangesSince => {
                            if changes_since.is_some() {
                                return Err(de::Error::duplicate_field("changes_since"));
                            }
                            changes_since = Some(map.next_value_seed(U64Wire)?);
                        }
                        ResponseKey::Events => {
                            if events.is_some() {
                                return Err(de::Error::duplicate_field("events"));
                            }
                            events = Some(map.next_value::<Vec<ChangesSinceEvent>>()?);
                        }
                        ResponseKey::GapAt => {
                            if gap_at.is_some() {
                                return Err(de::Error::duplicate_field("gap_at"));
                            }
                            gap_at = Some(map.next_value_seed(OptionalU64Wire)?);
                        }
                        ResponseKey::VisibleThrough => {
                            if visible_through.is_some() {
                                return Err(de::Error::duplicate_field("visible_through"));
                            }
                            visible_through = Some(map.next_value_seed(OptionalU64Wire)?);
                        }
                        ResponseKey::LineageId => {
                            if lineage_id.is_some() {
                                return Err(de::Error::duplicate_field("lineage_id"));
                            }
                            lineage_id = Some(
                                validate_lineage_id(map.next_value::<Option<String>>()?)
                                    .map_err(de::Error::custom)?,
                            );
                        }
                        ResponseKey::HistoryEpoch => {
                            if history_epoch.is_some() {
                                return Err(de::Error::duplicate_field("history_epoch"));
                            }
                            history_epoch = Some(map.next_value_seed(OptionalU64Wire)?);
                        }
                        ResponseKey::UnknownId(id) => {
                            if !seen_ids.insert(id) {
                                return Err(de::Error::custom(
                                    "duplicate changes-since response member",
                                ));
                            }
                            let _: IgnoredAny = map.next_value()?;
                        }
                        ResponseKey::UnknownName(name) => {
                            if !seen_names.insert(name) {
                                return Err(de::Error::custom(
                                    "duplicate changes-since response member",
                                ));
                            }
                            let _: IgnoredAny = map.next_value()?;
                        }
                    }
                }
                Ok(ChangesSinceResponse {
                    changes_since: changes_since
                        .ok_or_else(|| de::Error::missing_field("changes_since"))?,
                    events: events.ok_or_else(|| de::Error::missing_field("events"))?,
                    gap_at: gap_at.unwrap_or_default(),
                    visible_through: visible_through.unwrap_or_default(),
                    lineage_id: lineage_id.unwrap_or_default(),
                    history_epoch: history_epoch.unwrap_or_default(),
                })
            }
        }

        deserializer.deserialize_struct(
            "ChangesSinceResponse",
            &[
                "changes_since",
                "events",
                "gap_at",
                "visible_through",
                "lineage_id",
                "history_epoch",
            ],
            ResponseVisitor,
        )
    }
}

impl ChangesSinceResponse {
    /// Decode the admin payload as the client receives it: the
    /// `QueryResult` record is the payload `QueryValue` the server built.
    pub fn from_query_value(value: &QueryValue) -> Result<Self, String> {
        let QueryValue::Map(map) = value else {
            return Err(format!(
                "changes_since payload must be a map, got {value:?}"
            ));
        };
        let changes_since = parse_u64(require_field(map, "changes_since")?)?;
        let events_value = require_field(map, "events")?;
        let Some(items) = list_items(events_value) else {
            return Err(format!(
                "changes_since events must be a list, got {events_value:?}"
            ));
        };
        let events = items
            .into_iter()
            .map(parse_event)
            .collect::<Result<Vec<_>, String>>()?;
        let gap_at = parse_optional_u64(map.get("gap_at"))?;
        let visible_through = parse_optional_u64(map.get("visible_through"))?;
        let lineage_id = parse_optional_lineage_id(map.get("lineage_id"))?;
        let history_epoch = parse_optional_u64(map.get("history_epoch"))?;
        Ok(Self {
            changes_since,
            events,
            gap_at,
            visible_through,
            lineage_id,
            history_epoch,
        })
    }
}

fn require_field<'a>(
    map: &'a TMap<String, QueryValue>,
    key: &str,
) -> Result<&'a QueryValue, String> {
    map.get(key)
        .ok_or_else(|| format!("changes_since payload missing field `{key}`"))
}

fn parse_str_field<'a>(map: &'a TMap<String, QueryValue>, key: &str) -> Result<&'a str, String> {
    match require_field(map, key)? {
        QueryValue::Str(value) => Ok(value),
        other => Err(format!("field `{key}` must be a string, got {other:?}")),
    }
}

fn parse_u64(value: &QueryValue) -> Result<u64, String> {
    match value {
        QueryValue::Int(value) => {
            u64::try_from(*value).map_err(|_| format!("negative position: {value}"))
        }
        QueryValue::Big(value) => {
            u64::try_from(value.clone()).map_err(|_| format!("position out of range: {value}"))
        }
        QueryValue::Str(value) => value
            .parse::<u64>()
            .map_err(|error| format!("invalid position string: {error}")),
        other => Err(format!("expected a position, got {other:?}")),
    }
}

fn parse_optional_lineage_id(value: Option<&QueryValue>) -> Result<Option<String>, String> {
    match value {
        None | Some(QueryValue::Null) => Ok(None),
        Some(QueryValue::Str(value)) => validate_lineage_id(Some(value.clone())),
        Some(other) => Err(format!("lineage_id must be a string, got {other:?}")),
    }
}

fn validate_lineage_id(value: Option<String>) -> Result<Option<String>, String> {
    match value {
        None => Ok(None),
        Some(value)
            if value.len() == 32
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)) =>
        {
            Ok(Some(value))
        }
        Some(_) => Err("lineage_id must be 32 lowercase hexadecimal characters".into()),
    }
}

fn parse_optional_u64(value: Option<&QueryValue>) -> Result<Option<u64>, String> {
    match value {
        None | Some(QueryValue::Null) => Ok(None),
        Some(value) => parse_u64(value).map(Some),
    }
}

fn list_items(value: &QueryValue) -> Option<Vec<&QueryValue>> {
    match value {
        QueryValue::List(items) => Some(items.iter().collect()),
        QueryValue::Set(items) => Some(items.iter().collect()),
        _ => None,
    }
}

fn parse_bytes(value: &QueryValue, what: &str) -> Result<Vec<u8>, String> {
    if let QueryValue::Bin(bytes) = value {
        return Ok(bytes.clone());
    }
    let Some(items) = list_items(value) else {
        return Err(format!("{what} expected bin or bytes, got {value:?}"));
    };
    items
        .into_iter()
        .map(|item| match item {
            QueryValue::Int(byte) => {
                u8::try_from(*byte).map_err(|_| format!("{what} byte out of range: {byte}"))
            }
            other => Err(format!("{what} expected a byte, got {other:?}")),
        })
        .collect()
}

fn parse_actor(value: &QueryValue) -> Result<Actor, String> {
    match value {
        QueryValue::Str(name) if name == "System" => Ok(Actor::System),
        QueryValue::Map(map) => {
            let mut entries = map.iter();
            let (name, id) = entries
                .next()
                .ok_or_else(|| "actor map is empty".to_owned())?;
            if entries.next().is_some() {
                return Err("actor map must have one entry".to_owned());
            }
            match name.as_str() {
                "Admin" => Ok(Actor::Admin(parse_u64(id)?)),
                "User" => Ok(Actor::User(parse_u64(id)?)),
                other => Err(format!("unknown actor variant {other:?}")),
            }
        }
        other => Err(format!("invalid actor shape: {other:?}")),
    }
}

fn parse_change(value: &QueryValue) -> Result<ChangesSinceRecordChange, String> {
    let QueryValue::Map(map) = value else {
        return Err(format!("record change must be a map, got {value:?}"));
    };
    let table = parse_str_field(map, "table")?.to_owned();
    let key = parse_bytes(require_field(map, "key")?, "key")?;
    let op = match parse_str_field(map, "op")? {
        "Put" => ChangeOpKind::Put,
        "Delete" => ChangeOpKind::Delete,
        other => return Err(format!("unknown change op {other:?}")),
    };
    let value = match require_field(map, "value")? {
        QueryValue::Null => None,
        bytes => Some(parse_bytes(bytes, "value")?),
    };
    let incarnation = match map.get("incarnation") {
        None | Some(QueryValue::Null) => None,
        Some(bytes) => Some(
            <[u8; 16]>::try_from(parse_bytes(bytes, "incarnation")?)
                .map_err(|_| "incarnation must be 16 bytes".to_owned())?,
        ),
    };
    Ok(ChangesSinceRecordChange {
        table,
        key,
        op,
        value,
        incarnation,
    })
}

fn parse_event(value: &QueryValue) -> Result<ChangesSinceEvent, String> {
    let QueryValue::Map(map) = value else {
        return Err(format!("event must be a map, got {value:?}"));
    };
    let repo = parse_str_field(map, "repo")?.to_owned();
    let commit_version = parse_u64(require_field(map, "commit_version")?)?;
    let tx_id = parse_u64(require_field(map, "tx_id")?)?;
    let actor = parse_actor(require_field(map, "actor")?)?;
    let timestamp_ns = parse_u64(require_field(map, "timestamp_ns")?)?;
    let changes_value = require_field(map, "changes")?;
    let Some(changes_items) = list_items(changes_value) else {
        return Err(format!("changes must be a list, got {changes_value:?}"));
    };
    let changes = changes_items
        .into_iter()
        .map(parse_change)
        .collect::<Result<Vec<_>, String>>()?;
    Ok(ChangesSinceEvent {
        repo,
        commit_version,
        tx_id,
        actor,
        timestamp_ns,
        changes,
    })
}
