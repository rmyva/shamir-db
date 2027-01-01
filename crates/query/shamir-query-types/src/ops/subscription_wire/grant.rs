//! Slot-qualified subscription grant result value (`results[alias].value`).
//!
//! Wire allocation (report 451 §2): the grant union lives ONLY in a
//! result **value slot** — tags **9 = SubscribeGrant**, **10 =
//! UnsubscribeGrant** — never inside `records` and never as a
//! `QueryRecord::TypedReply` id. Record-only ids 0–2 (export), 3
//! (forbidden), 4 (changes-since), 5–7 (migration apply/plan/status),
//! 8 (real replication status) are reserved by
//! `crate::read::receipts::ReplyTypeId` and are refused here; a shared
//! ID parser must never accept 9/10 in `records` or 0–8 in a grant.
//!
//! Canonical numeric form: one-entry unsigned map `{tag: payload}`,
//! payload a numeric-keyed struct map. Canonical writers omit absent
//! optional members (`sub`/`error`); a present member is never nil. A
//! subscribe payload must contain exactly one of `sub` or `error`.
//! Decode is strict: unsigned keys only (wider uint markers such as
//! `cc`/`cf` are accepted; signed, string or byte keys refused),
//! duplicates refused, unknown ids refused, whole input consumed.
//!
//! Named grant projections are not part of this wire representation:
//! the module's grant wire form is numeric-only, and no writer is
//! implemented here.
use serde::de::{self, Deserializer, IgnoredAny, MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};
use std::collections::BTreeSet;
use std::fmt;

use super::data::StrictU64;
use super::error::SubscriptionWireError;
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use crate::wire::WireFault;

/// Result-value tag of a subscribe grant.
pub const SUBSCRIBE_GRANT_TAG: u64 = 9;
/// Result-value tag of an unsubscribe grant.
pub const UNSUBSCRIBE_GRANT_TAG: u64 = 10;

impl From<StrictIdsError<rmp_serde::decode::Error>> for SubscriptionWireError {
    fn from(error: StrictIdsError<rmp_serde::decode::Error>) -> Self {
        match &error {
            StrictIdsError::Decode(e) if e.to_string().contains("trailing bytes") => {
                SubscriptionWireError::TrailingBytes
            }
            StrictIdsError::InvalidIdentifier => {
                SubscriptionWireError::InvalidShape("unsigned identifier required")
            }
            StrictIdsError::MultipleEntries => {
                SubscriptionWireError::InvalidShape("exactly one union entry required")
            }
            StrictIdsError::PositionalStruct => {
                SubscriptionWireError::InvalidShape("maps only, not positional arrays")
            }
            StrictIdsError::InvalidShape => {
                SubscriptionWireError::InvalidShape("union must be a one-entry unsigned map")
            }
            StrictIdsError::Decode(e) => SubscriptionWireError::Decode(e.to_string()),
            StrictIdsError::Member { .. } => SubscriptionWireError::Decode(error.to_string()),
        }
    }
}

/// Typed subscribe grant carried in `results[alias].value`.
///
/// Numeric form `{0: true, 1: sources_count, 2: sub?, 3: error?, 4: lineage_id?, 5: history_epoch?}`.
/// Validity rules enforced on decode: the marker must be `true`; exactly
/// one of `sub` (granted stream id) and `error` (per-alias cap refusal)
/// is required. A whole-request refusal is a DB error, never a grant.
/// Optional identity is emitted only when known (and never on a refusal);
/// legacy four-member payloads remain accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SubscribeGrant {
    /// Always `true` on the wire; the value's presence marks a grant slot.
    pub subscription_grant: bool,
    /// Number of sources the subscription was validated against.
    pub sources_count: u64,
    /// Assigned subscription id; present exactly when the stream was
    /// activated (absent on a per-alias cap refusal).
    pub sub: Option<u64>,
    /// Typed per-source refusal; never contains a diagnostic string.
    pub error: Option<WireFault>,
    /// Optional opaque repository lineage identifier; absent on older servers.
    pub lineage_id: Option<String>,
    /// Optional repository history epoch.
    pub history_epoch: Option<u64>,
}

impl SubscribeGrant {
    /// Granted-stream constructor: marker `true`, id assigned.
    pub fn granted(sources_count: u64, sub: u64) -> Self {
        Self {
            subscription_grant: true,
            sources_count,
            sub: Some(sub),
            error: None,
            lineage_id: None,
            history_epoch: None,
        }
    }

    /// Attach the subscribed repository identity to a granted stream.
    pub fn with_identity(self, lineage_id: [u8; 16], history_epoch: u64) -> Self {
        self.with_lineage_id(
            lineage_id
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>(),
        )
        .with_history_epoch(history_epoch)
    }

    /// Set the optional repository lineage id.
    pub fn with_lineage_id(mut self, lineage_id: impl Into<String>) -> Self {
        self.lineage_id = Some(lineage_id.into());
        self
    }

    /// Set the optional repository history epoch.
    pub fn with_history_epoch(mut self, history_epoch: u64) -> Self {
        self.history_epoch = Some(history_epoch);
        self
    }

    /// Per-alias cap-refusal constructor: marker `true`, no id.
    pub fn refused(sources_count: u64, error: WireFault) -> Self {
        Self {
            subscription_grant: true,
            sources_count,
            sub: None,
            error: Some(error),
            lineage_id: None,
            history_epoch: None,
        }
    }

    fn validate(&self) -> Result<(), SubscriptionWireError> {
        if !self.subscription_grant {
            return Err(SubscriptionWireError::InvalidValue(
                "subscription_grant marker must be true",
            ));
        }
        if self.error.is_some() && (self.lineage_id.is_some() || self.history_epoch.is_some()) {
            return Err(SubscriptionWireError::InvalidValue(
                "a refused grant cannot carry repository identity",
            ));
        }
        match (&self.sub, &self.error) {
            (Some(_), Some(_)) => Err(SubscriptionWireError::InvalidValue(
                "a grant cannot carry both sub and error",
            )),
            (None, None) => Err(SubscriptionWireError::InvalidValue(
                "a grant must carry either sub or error",
            )),
            _ => Ok(()),
        }
    }
}

impl Serialize for SubscribeGrant {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.validate().map_err(serde::ser::Error::custom)?;
        let mut map = serializer.serialize_map(Some(
            2 + usize::from(self.sub.is_some())
                + usize::from(self.error.is_some())
                + usize::from(self.lineage_id.is_some())
                + usize::from(self.history_epoch.is_some()),
        ))?;
        map.serialize_entry(&0u64, &self.subscription_grant)?;
        map.serialize_entry(&1u64, &self.sources_count)?;
        if let Some(sub) = self.sub {
            map.serialize_entry(&2u64, &sub)?;
        }
        if let Some(error) = &self.error {
            map.serialize_entry(&3u64, error)?;
        }
        if let Some(lineage_id) = &self.lineage_id {
            map.serialize_entry(&4u64, lineage_id)?;
        }
        if let Some(history_epoch) = self.history_epoch {
            map.serialize_entry(&5u64, &history_epoch)?;
        }
        map.end()
    }
}
impl<'de> serde::Deserialize<'de> for SubscribeGrant {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(SubscribeGrantVisitor)
    }
}

struct SubscribeGrantVisitor;

impl<'de> Visitor<'de> for SubscribeGrantVisitor {
    type Value = SubscribeGrant;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a numeric-keyed subscribe grant map (ids 0..=5)")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut subscription_grant: Option<bool> = None;
        let mut sources_count: Option<u64> = None;
        let mut sub: Option<u64> = None;
        let mut error: Option<WireFault> = None;
        let mut lineage_id: Option<String> = None;
        let mut history_epoch: Option<u64> = None;
        let mut seen = BTreeSet::new();
        while let Some(id) = map.next_key::<StrictU64>()? {
            let id = id.0;
            if !seen.insert(id) {
                return Err(de::Error::custom(format!(
                    "duplicate subscription grant field id {id}"
                )));
            }
            match id {
                0 => subscription_grant = Some(map.next_value()?),
                1 => sources_count = Some(map.next_value::<StrictU64>()?.0),
                2 => sub = Some(map.next_value::<StrictU64>()?.0),
                3 => error = Some(map.next_value()?),
                4 => lineage_id = Some(map.next_value()?),
                5 => history_epoch = Some(map.next_value::<StrictU64>()?.0),
                _ => {
                    return Err(de::Error::custom(format!(
                        "unknown subscription grant field id {id}"
                    )))
                }
            }
        }
        let subscription_grant =
            subscription_grant.ok_or_else(|| de::Error::missing_field("subscription_grant"))?;
        let sources_count =
            sources_count.ok_or_else(|| de::Error::missing_field("sources_count"))?;
        let grant = SubscribeGrant {
            subscription_grant,
            sources_count,
            sub,
            error,
            lineage_id,
            history_epoch,
        };
        grant.validate().map_err(de::Error::custom)?;
        Ok(grant)
    }

    fn visit_seq<A: de::SeqAccess<'de>>(self, _: A) -> Result<Self::Value, A::Error> {
        Err(de::Error::custom(
            "subscribe grant must be a map, not an array",
        ))
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Err(de::Error::custom("subscribe grant must be a map"))
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(de::Error::custom("subscribe grant must be a map"))
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Err(de::Error::custom("subscribe grant must be a map"))
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Err(de::Error::custom("subscribe grant must be a map"))
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Err(de::Error::custom("subscribe grant must be a map"))
    }

    fn visit_bytes<E: de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
        Err(de::Error::custom("subscribe grant must be a map"))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Err(de::Error::custom("subscribe grant must be a map"))
    }
}

/// Typed unsubscribe grant carried in `results[alias].value`.
///
/// Numeric form `{0: true, 1: sub_id}`. `sub_id` is the ORIGINAL
/// unsigned id echoed back — never the historical `as i64` cast.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnsubscribeGrant {
    /// Always `true` on the wire.
    pub unsubscribe_grant: bool,
    /// The original unsigned `u64` id the request asked to remove.
    pub sub_id: u64,
}

impl UnsubscribeGrant {
    /// Constructor with the marker fixed to `true`.
    pub fn new(sub_id: u64) -> Self {
        Self {
            unsubscribe_grant: true,
            sub_id,
        }
    }
}

impl<'de> serde::Deserialize<'de> for UnsubscribeGrant {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(UnsubscribeGrantVisitor)
    }
}

struct UnsubscribeGrantVisitor;

impl<'de> Visitor<'de> for UnsubscribeGrantVisitor {
    type Value = UnsubscribeGrant;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a numeric-keyed unsubscribe grant map (ids 0, 1)")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut unsubscribe_grant: Option<bool> = None;
        let mut sub_id: Option<u64> = None;
        let mut seen = BTreeSet::new();
        while let Some(id) = map.next_key::<StrictU64>()? {
            let id = id.0;
            if !seen.insert(id) {
                return Err(de::Error::custom(format!(
                    "duplicate unsubscribe grant field id {id}"
                )));
            }
            match id {
                0 => unsubscribe_grant = Some(map.next_value()?),
                1 => sub_id = Some(map.next_value::<StrictU64>()?.0),
                _ => {
                    return Err(de::Error::custom(format!(
                        "unknown unsubscribe grant field id {id}"
                    )))
                }
            }
        }
        let unsubscribe_grant =
            unsubscribe_grant.ok_or_else(|| de::Error::missing_field("unsubscribe_grant"))?;
        if !unsubscribe_grant {
            return Err(de::Error::custom("unsubscribe_grant marker must be true"));
        }
        let sub_id = sub_id.ok_or_else(|| de::Error::missing_field("sub_id"))?;
        Ok(UnsubscribeGrant {
            unsubscribe_grant,
            sub_id,
        })
    }

    fn visit_seq<A: de::SeqAccess<'de>>(self, _: A) -> Result<Self::Value, A::Error> {
        Err(de::Error::custom(
            "unsubscribe grant must be a map, not an array",
        ))
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Err(de::Error::custom("unsubscribe grant must be a map"))
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(de::Error::custom("unsubscribe grant must be a map"))
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Err(de::Error::custom("unsubscribe grant must be a map"))
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Err(de::Error::custom("unsubscribe grant must be a map"))
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Err(de::Error::custom("unsubscribe grant must be a map"))
    }

    fn visit_bytes<E: de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
        Err(de::Error::custom("unsubscribe grant must be a map"))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Err(de::Error::custom("unsubscribe grant must be a map"))
    }
}

/// The slot-qualified grant union: exactly one of tags 9 / 10.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubscriptionResultValue {
    /// A subscribe grant (tag 9).
    Subscribe(SubscribeGrant),
    /// An unsubscribe grant (tag 10).
    Unsubscribe(UnsubscribeGrant),
}

impl Serialize for SubscriptionResultValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(1))?;
        match self {
            Self::Subscribe(grant) => map.serialize_entry(&SUBSCRIBE_GRANT_TAG, grant)?,
            Self::Unsubscribe(grant) => map.serialize_entry(&UNSUBSCRIBE_GRANT_TAG, grant)?,
        }
        map.end()
    }
}

impl<'de> serde::Deserialize<'de> for SubscriptionResultValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(SubscriptionResultValueVisitor)
    }
}

struct SubscriptionResultValueVisitor;

impl<'de> Visitor<'de> for SubscriptionResultValueVisitor {
    type Value = SubscriptionResultValue;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a one-entry unsigned grant map (tag 9 or 10)")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let Some(tag) = map.next_key::<StrictU64>()? else {
            return Err(de::Error::custom("empty grant union map"));
        };
        let value = match tag.0 {
            SUBSCRIBE_GRANT_TAG => Self::Value::Subscribe(map.next_value()?),
            UNSUBSCRIBE_GRANT_TAG => Self::Value::Unsubscribe(map.next_value()?),
            other => {
                return Err(de::Error::custom(format!(
                    "unknown grant union tag {other} (record-only ids 0..=8 are refused in a value slot)"
                )))
            }
        };
        if map.next_key::<IgnoredAny>()?.is_some() {
            return Err(de::Error::custom(
                "grant union must contain exactly one entry",
            ));
        }
        Ok(value)
    }

    fn visit_seq<A: de::SeqAccess<'de>>(self, _: A) -> Result<Self::Value, A::Error> {
        Err(de::Error::custom("grant union must be a map, not an array"))
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Err(de::Error::custom("grant union must be a one-entry map"))
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(de::Error::custom("grant union must be a one-entry map"))
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Err(de::Error::custom("grant union must be a one-entry map"))
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Err(de::Error::custom("grant union must be a one-entry map"))
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Err(de::Error::custom("grant union must be a one-entry map"))
    }

    fn visit_bytes<E: de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
        Err(de::Error::custom("grant union must be a one-entry map"))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Err(de::Error::custom("grant union must be a one-entry map"))
    }
}

/// Strictly decode a whole grant value-slot payload (tag 9/10 union).
/// Trailing bytes are refused.
pub fn decode_grant(bytes: &[u8]) -> Result<SubscriptionResultValue, SubscriptionWireError> {
    wire_decode(bytes).map_err(SubscriptionWireError::from)
}

/// Canonical numeric encoding of a grant value-slot payload.
pub fn encode_grant(value: &SubscriptionResultValue) -> Result<Vec<u8>, SubscriptionWireError> {
    wire_encode(value).map_err(|e| SubscriptionWireError::Encode(e.to_string()))
}
