//! [`ChangesSinceResponse`] — typed decode of the `changes_since` admin
//! response payload.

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
/// older servers when the repo gate is not initialized, hence
/// `#[serde(default)]` so payloads from older servers still decode.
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
        Ok(Self {
            changes_since,
            events,
            gap_at,
            visible_through,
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
