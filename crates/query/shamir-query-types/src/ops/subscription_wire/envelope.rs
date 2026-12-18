//! Outer subscription push root — one separate struct, distinct from
//! the ordinary named response envelope.
//!
//! Wire allocation (report 451 §2): numeric map
//! `{0 kind, 1 sub:u64, 2 seq:u64, 3 data?:bin, 4 gap_at?:u64}` with
//! [`PushKind`] = bare unsigned **Event 0, Gap 1, SlowConsumer 2,
//! Ready 3, Closed 4** (declaration order, NOT chronology). Event
//! requires exactly one `data` bin and no gap field; Gap carries no
//! data and an optional position; the other kinds carry neither.
//! Canonical writers omit absent members — new numeric optional
//! metadata means absent, never present nil — and empty bin is
//! distinct from absent at the [`SubscriptionData`](super::data::SubscriptionData)
//! boundary. Decode is strict: unsigned keys only (wider uint markers
//! accepted), duplicates and unknown ids refused, and the whole input
//! must be one push root (trailing bytes refused). The bin's contents
//! are opaque here and decoded separately.

use serde::de::{self, Deserializer, MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};
use std::collections::BTreeSet;
use std::fmt;

use super::data::StrictU64;
use super::error::SubscriptionWireError;
use crate::wire::codec::{wire_decode, wire_encode};
use crate::wire::preflight::numeric_caps::push_data_is_raw_bin;

/// Outer push kind (bare unsigned, declaration order).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushKind {
    /// Live/replayed/snapshot data event (tag 0) — one `data` bin.
    Event = 0,
    /// Journal gap marker (tag 1) — optional `gap_at` position, no data.
    Gap = 1,
    /// Consumer too slow; the stream ends (tag 2) — no data, no gap.
    SlowConsumer = 2,
    /// Initial snapshot delivered (tag 3) — no data, no gap.
    Ready = 3,
    /// Stream terminated (tag 4) — no data, no gap.
    Closed = 4,
}

impl PushKind {
    fn id(self) -> u64 {
        self as u64
    }

    fn from_id(id: u64) -> Result<Self, String> {
        match id {
            0 => Ok(Self::Event),
            1 => Ok(Self::Gap),
            2 => Ok(Self::SlowConsumer),
            3 => Ok(Self::Ready),
            4 => Ok(Self::Closed),
            other => Err(format!("unknown push kind tag {other}")),
        }
    }
}

/// One separately-decodable outer subscription push.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionPush {
    /// The push kind.
    pub kind: PushKind,
    /// Subscription id this frame belongs to.
    pub sub: u64,
    /// Sequence number (monotonic per stream; Gap and a following
    /// Closed may legitimately share a seq).
    pub seq: u64,
    /// The raw `data` bin for [`PushKind::Event`] (decoded separately
    /// as a `SubscriptionData` root); `None` for every other kind.
    pub data: Option<Vec<u8>>,
    /// Gap position for [`PushKind::Gap`]; `None` = unknown position.
    pub gap_at: Option<u64>,
}

impl SubscriptionPush {
    /// Event constructor with the raw inner-data bin.
    pub fn event(sub: u64, seq: u64, data: Vec<u8>) -> Self {
        Self {
            kind: PushKind::Event,
            sub,
            seq,
            data: Some(data),
            gap_at: None,
        }
    }

    /// Gap constructor; `gap_at` may be `None` (unknown position).
    pub fn gap(sub: u64, seq: u64, gap_at: Option<u64>) -> Self {
        Self {
            kind: PushKind::Gap,
            sub,
            seq,
            data: None,
            gap_at,
        }
    }

    /// Control-frame constructor (SlowConsumer / Ready / Closed).
    pub fn control(kind: PushKind, sub: u64, seq: u64) -> Self {
        Self {
            kind,
            sub,
            seq,
            data: None,
            gap_at: None,
        }
    }

    fn validate(&self) -> Result<(), SubscriptionWireError> {
        match self.kind {
            PushKind::Event => {
                if self.data.is_none() {
                    return Err(SubscriptionWireError::InvalidValue(
                        "an Event push requires a data bin",
                    ));
                }
                if self.gap_at.is_some() {
                    return Err(SubscriptionWireError::InvalidValue(
                        "an Event push carries no gap position",
                    ));
                }
            }
            PushKind::Gap => {
                if self.data.is_some() {
                    return Err(SubscriptionWireError::InvalidValue(
                        "a Gap push carries no data bin",
                    ));
                }
            }
            PushKind::SlowConsumer | PushKind::Ready | PushKind::Closed => {
                if self.data.is_some() || self.gap_at.is_some() {
                    return Err(SubscriptionWireError::InvalidValue(
                        "control pushes carry neither data nor a gap position",
                    ));
                }
            }
        }
        Ok(())
    }
}

impl Serialize for SubscriptionPush {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.validate().map_err(serde::ser::Error::custom)?;
        let mut len = 3;
        if self.data.is_some() {
            len += 1;
        }
        if self.gap_at.is_some() {
            len += 1;
        }
        let mut map = serializer.serialize_map(Some(len))?;
        map.serialize_entry(&0u64, &self.kind.id())?;
        map.serialize_entry(&1u64, &self.sub)?;
        map.serialize_entry(&2u64, &self.seq)?;
        if let Some(data) = &self.data {
            // The bin adapter: the data rides as MessagePack BIN (c4/c5/c6),
            // never as a sequence of byte integers.
            map.serialize_entry(&3u64, &BinCodec(data))?;
        }
        if let Some(gap_at) = &self.gap_at {
            map.serialize_entry(&4u64, gap_at)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for SubscriptionPush {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(PushVisitor)
    }
}

/// `&[u8]` serialized ONLY as a MessagePack bin — the wire contract for
/// the push `data` member (`c4`/`c5`/`c6`), never a sequence of byte
/// integers.
struct BinCodec<'a>(&'a [u8]);

impl Serialize for BinCodec<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(self.0)
    }
}

/// `Vec<u8>` deserialized ONLY from a MessagePack bin — arrays of byte
/// integers, nil and scalars are refused so an Event `data` can never be
/// a lookalike sequence.
struct RawBin(Vec<u8>);

impl<'de> Deserialize<'de> for RawBin {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BinVisitor;
        impl<'de> Visitor<'de> for BinVisitor {
            type Value = RawBin;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a MessagePack bin")
            }
            fn visit_bytes<E: de::Error>(self, v: &[u8]) -> Result<RawBin, E> {
                Ok(RawBin(v.to_vec()))
            }
            fn visit_byte_buf<E: de::Error>(self, v: Vec<u8>) -> Result<RawBin, E> {
                Ok(RawBin(v))
            }
        }
        deserializer.deserialize_any(BinVisitor)
    }
}

struct PushVisitor;
impl<'de> Visitor<'de> for PushVisitor {
    type Value = SubscriptionPush;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a numeric-keyed push map (ids 0..=4)")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut kind: Option<u64> = None;
        let mut sub: Option<u64> = None;
        let mut seq: Option<u64> = None;
        let mut data: Option<Vec<u8>> = None;
        let mut gap_at: Option<u64> = None;
        let mut seen = BTreeSet::new();
        while let Some(id) = map.next_key::<StrictU64>()? {
            if !seen.insert(id.0) {
                return Err(de::Error::custom(format!(
                    "duplicate push field id {}",
                    id.0
                )));
            }
            match id.0 {
                0 => kind = Some(map.next_value::<StrictU64>()?.0),
                1 => sub = Some(map.next_value::<StrictU64>()?.0),
                2 => seq = Some(map.next_value::<StrictU64>()?.0),
                3 => {
                    data = Some(map.next_value::<RawBin>()?.0);
                }
                4 => gap_at = Some(map.next_value::<StrictU64>()?.0),
                _ => {
                    return Err(de::Error::custom(format!("unknown push field id {}", id.0)));
                }
            }
        }
        let kind = kind.ok_or_else(|| de::Error::missing_field("kind"))?;
        let sub = sub.ok_or_else(|| de::Error::missing_field("sub"))?;
        let seq = seq.ok_or_else(|| de::Error::missing_field("seq"))?;
        let kind = PushKind::from_id(kind).map_err(de::Error::custom)?;
        let push = SubscriptionPush {
            kind,
            sub,
            seq,
            data,
            gap_at,
        };
        push.validate().map_err(de::Error::custom)?;
        Ok(push)
    }

    fn visit_seq<A: de::SeqAccess<'de>>(self, _: A) -> Result<Self::Value, A::Error> {
        Err(de::Error::custom("push must be a map, not an array"))
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Err(de::Error::custom("push must be a map"))
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(de::Error::custom("push must be a map"))
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Err(de::Error::custom("push must be a map"))
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Err(de::Error::custom("push must be a map"))
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Err(de::Error::custom("push must be a map"))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Err(de::Error::custom("push must be a map"))
    }
}

/// Strictly decode one complete outer push root; trailing bytes are
/// refused. The `data` bin is returned raw — decode its single
/// `SubscriptionData` value separately with
/// [`decode_subscription_data`](super::data::decode_subscription_data).
pub fn decode_push(bytes: &[u8]) -> Result<SubscriptionPush, SubscriptionWireError> {
    if bytes.is_empty() {
        return Err(SubscriptionWireError::InvalidShape("empty push root"));
    }
    if !push_data_is_raw_bin(bytes) {
        return Err(SubscriptionWireError::InvalidShape(
            "push data must be a raw bin",
        ));
    }
    wire_decode(bytes).map_err(SubscriptionWireError::from)
}

/// Canonical numeric encoding of an outer push root (absent members
/// omitted; the data bin kept verbatim).
pub fn encode_push(push: &SubscriptionPush) -> Result<Vec<u8>, SubscriptionWireError> {
    wire_encode(push).map_err(|e| SubscriptionWireError::Encode(e.to_string()))
}
