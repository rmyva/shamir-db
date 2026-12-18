//! Numeric wire DTOs for the control dictionary ops (60 dump / 61 touch)
//! and the dictionary reply record 21 (field-id-wire §B, dictionary
//! delivery design §§0–3).
//!
//! Wire shapes (MessagePack, unsigned member keys, no named surface):
//!
//! - op 60 dump payload: `{0:repo, 1:since?, 2:Inc?}` — no `since`/`Inc`
//!   is a full dump, both together is a delta refresh fenced on `Inc`.
//! - op 61 touch payload: `{0:repo, 1:[name…], 2:Inc}`.
//! - reply record 21 payload: `{0:60|61, 1:Inc, 2:W|observed_high,
//!   3:[[F,name]…] | [F…]}` — kind 60 carries id/name pairs sorted by `F`
//!   ascending, kind 61 carries freshly minted ids in exact request order.
//!
//! `Inc` is the opaque 16-byte dictionary-instance token (BIN16); `F` is a
//! nonzero published field id. Both directions refuse duplicate, unknown
//! or missing members and noncanonical widths.

use serde::de::{self, DeserializeSeed, MapAccess, Visitor};
use serde::ser::{SerializeMap, SerializeSeq, Serializer};
use serde::{Deserialize, Deserializer, Serialize};

use crate::wire::codec::is_wire_mode;
use shamir_collections::TSet;

/// Admission-side touch caps reused verbatim (field-id-wire §B.5: enforce
/// name/byte/entry limits before allocation, charge existing repo quota).
use shamir_types::core::interner::quota::{
    MAX_REGISTRATION_NAMES_PER_REQUEST, MAX_REGISTRATION_NAME_BYTES,
};

/// Decode-side ceiling for one reply record's entry list. A hostile frame
/// is additionally bounded by the transport frame budget; this cap keeps a
/// single record from staging an unbounded vector.
pub(crate) const MAX_REPLY_DICTIONARY_ENTRIES: usize = 1 << 20;

/// `Inc` = opaque BIN16 dictionary-instance token issued by the server.
pub(crate) const INC_BYTES: usize = 16;

/// Serde helper: serialize a byte slice as a MessagePack BIN.
struct Bin<'a>(&'a [u8]);

impl Serialize for Bin<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(self.0)
    }
}

/// Typed decode error text; names the offending member id and expected type.
fn invalid<E: de::Error>(detail: &'static str) -> E {
    de::Error::custom(detail)
}

/// Validate one decoded `Inc` candidate: exactly [`INC_BYTES`].
fn inc_from_bytes<E: de::Error>(bytes: Vec<u8>) -> Result<[u8; INC_BYTES], E> {
    bytes
        .try_into()
        .map_err(|_| invalid("dictionary incarnation must be a 16-byte bin (member Inc)"))
}

fn validate_dump_entries<E: de::Error>(
    entries: Vec<(u64, String)>,
) -> Result<Vec<(u64, String)>, E> {
    if entries.len() > MAX_REPLY_DICTIONARY_ENTRIES {
        return Err(invalid("dictionary reply exceeds the entry cap (member 3)"));
    }
    let mut previous = 0u64;
    let mut names = TSet::default();
    for (id, name) in &entries {
        let id = *id;
        if id == 0 {
            return Err(invalid("dictionary entry id must be nonzero (member 3)"));
        }
        if id <= previous {
            return Err(invalid(
                "dictionary entries must be strictly ascending by id, no duplicates (member 3)",
            ));
        }
        previous = id;
        if name.is_empty() || name.len() > MAX_REGISTRATION_NAME_BYTES {
            return Err(invalid(
                "dictionary entry name must be 1..=MAX_REGISTRATION_NAME_BYTES bytes (member 3)",
            ));
        }
        if !names.insert(name.clone()) {
            return Err(invalid(
                "dictionary reply must be a bijection: duplicate name (member 3)",
            ));
        }
    }
    Ok(entries)
}

/// Dump a repo's dictionary (control op 60, numeric label 0 payload).
///
/// Without `since`/`incarnation`: full dump fenced on the live `Inc`.
/// With both: delta refresh returning entries with id > `since` from that
/// exact incarnation (field-id-wire §B.2–§B.3).
#[derive(Debug, Clone, PartialEq)]
pub struct InternerDumpOp {
    /// Repo whose dictionary to dump (control DTO names the repo itself;
    /// a control batch carries no scope table).
    pub interner_dump: String,
    /// Optional delta cursor: only entries with id > `since` are returned.
    pub since: Option<u64>,
    /// Optional incarnation fence; required together with `since` for a
    /// delta refresh.
    pub incarnation: Option<[u8; INC_BYTES]>,
}

impl Serialize for InternerDumpOp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !is_wire_mode() {
            return Err(serde::ser::Error::custom(
                "InternerDumpOp requires numeric wire encoding",
            ));
        }
        let members =
            1 + usize::from(self.since.is_some()) + usize::from(self.incarnation.is_some());
        let mut map = serializer.serialize_map(Some(members))?;
        map.serialize_entry(&0u8, &self.interner_dump)?;
        if let Some(since) = self.since {
            map.serialize_entry(&1u8, &since)?;
        }
        if let Some(incarnation) = &self.incarnation {
            map.serialize_entry(&2u8, &Bin(incarnation))?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for InternerDumpOp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !is_wire_mode() {
            return Err(de::Error::custom(
                "InternerDumpOp requires numeric wire decoding",
            ));
        }
        deserializer.deserialize_map(InternerDumpVisitor)
    }
}

struct InternerDumpVisitor;

impl<'de> Visitor<'de> for InternerDumpVisitor {
    type Value = InternerDumpOp;

    fn expecting(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("op-60 dump payload {0:repo, 1:since?, 2:Inc?}")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut repo = None;
        let mut since = None;
        let mut incarnation = None;
        while let Some(key) = map.next_key::<UnsignedMember>()? {
            match key.0 {
                0 if repo.is_none() => repo = Some(map.next_value::<String>()?),
                1 if since.is_none() => since = Some(map.next_value::<u64>()?),
                2 if incarnation.is_none() => {
                    let bytes = map.next_value::<Vec<u8>>()?;
                    incarnation = Some(inc_from_bytes(bytes)?);
                }
                _ => return Err(invalid("invalid or duplicate interner dump member (0|1|2)")),
            }
        }
        let repo = repo.ok_or_else(|| invalid("interner dump requires member 0: repo"))?;
        Ok(InternerDumpOp {
            interner_dump: repo,
            since,
            incarnation,
        })
    }
}

/// Register field NAMES on a repo (control op 61, numeric label 0 payload).
///
/// Registration requires Write on that repo (field-id-wire §B.5). The
/// reply carries freshly minted ids in exact request order — record 21,
/// kind 61.
#[derive(Debug, Clone, PartialEq)]
pub struct InternerTouchOp {
    /// Repo whose dictionary to touch.
    pub interner_touch: String,
    /// Field names to intern; never numeric ids.
    pub names: Vec<String>,
    /// Incarnation fence; a stale `Inc` fails the touch closed.
    pub incarnation: [u8; INC_BYTES],
}

impl Serialize for InternerTouchOp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !is_wire_mode() {
            return Err(serde::ser::Error::custom(
                "InternerTouchOp requires numeric wire encoding",
            ));
        }
        if self.names.len() > MAX_REGISTRATION_NAMES_PER_REQUEST {
            return Err(serde::ser::Error::custom(
                "interner touch exceeds the per-request name cap (member 1)",
            ));
        }
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry(&0u8, &self.interner_touch)?;
        map.serialize_entry(&1u8, &self.names)?;
        map.serialize_entry(&2u8, &Bin(&self.incarnation))?;
        map.end()
    }
}

impl<'de> Deserialize<'de> for InternerTouchOp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !is_wire_mode() {
            return Err(de::Error::custom(
                "InternerTouchOp requires numeric wire decoding",
            ));
        }
        deserializer.deserialize_map(InternerTouchVisitor)
    }
}

struct InternerTouchVisitor;

impl<'de> Visitor<'de> for InternerTouchVisitor {
    type Value = InternerTouchOp;

    fn expecting(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("op-61 touch payload {0:repo, 1:[name…], 2:Inc}")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut repo = None;
        let mut names = None;
        let mut incarnation = None;
        while let Some(key) = map.next_key::<UnsignedMember>()? {
            match key.0 {
                0 if repo.is_none() => repo = Some(map.next_value::<String>()?),
                1 if names.is_none() => names = Some(map.next_value::<TouchNames>()?),
                2 if incarnation.is_none() => {
                    let bytes = map.next_value::<Vec<u8>>()?;
                    incarnation = Some(inc_from_bytes(bytes)?);
                }
                _ => {
                    return Err(invalid(
                        "invalid or duplicate interner touch member (0|1|2)",
                    ))
                }
            }
        }
        let repo = repo.ok_or_else(|| invalid("interner touch requires member 0: repo"))?;
        let names = names.ok_or_else(|| invalid("interner touch requires member 1: names"))?;
        let incarnation =
            incarnation.ok_or_else(|| invalid("interner touch requires member 2: Inc"))?;
        Ok(InternerTouchOp {
            interner_touch: repo,
            names: names.0,
            incarnation,
        })
    }
}

/// Member-1 touch name list with per-request admission caps applied.
struct TouchNames(Vec<String>);

impl<'de> Deserialize<'de> for TouchNames {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let names = Vec::<String>::deserialize(deserializer)?;
        if names.len() > MAX_REGISTRATION_NAMES_PER_REQUEST {
            return Err(invalid(
                "interner touch exceeds the per-request name cap (member 1)",
            ));
        }
        for name in &names {
            if name.is_empty() || name.len() > MAX_REGISTRATION_NAME_BYTES {
                return Err(invalid(
                    "interner touch name must be 1..=MAX_REGISTRATION_NAME_BYTES bytes (member 1)",
                ));
            }
        }
        Ok(TouchNames(names))
    }
}

/// Dictionary reply record 21 payload (field-id-wire §B, design §2).
///
/// `{0:60|61, 1:Inc, 2:W|observed_high, 3:[[F,name]…] | [F…]}`. The
/// producer side is the server; the client validates incarnation,
/// interval coverage and bijection before any atomic merge (§B.3).
#[derive(Debug, Clone, PartialEq)]
pub enum DictionaryReceipt {
    /// Full or delta dump reply: `{0:60, 1:Inc, 2:W, 3:[[F,name]…]}`,
    /// entries strictly ascending by id, bijective in names.
    Dump(DictionaryDumpReceipt),
    /// Touch reply: `{0:61, 1:Inc, 2:observed_high, 3:[F…]}` in exact
    /// request order.
    Touch(DictionaryTouchReceipt),
}

/// Kind-60 payload of reply record 21.
#[derive(Debug, Clone, PartialEq)]
pub struct DictionaryDumpReceipt {
    /// Incarnation of the dumped dictionary.
    pub incarnation: [u8; INC_BYTES],
    /// `W`: the largest contiguous id prefix covered by this snapshot
    /// (0 for an empty dictionary).
    pub watermark: u64,
    /// `[F,name]` pairs, strictly ascending by `F`.
    pub entries: Vec<(u64, String)>,
}

/// Kind-61 payload of reply record 21.
#[derive(Debug, Clone, PartialEq)]
pub struct DictionaryTouchReceipt {
    /// Incarnation the ids were minted under.
    pub incarnation: [u8; INC_BYTES],
    /// Highest id observed in the dictionary after the touch (may exceed
    /// `W` when entries live above holes).
    pub observed_high: u64,
    /// Minted ids in exact request order; nonzero.
    pub ids: Vec<u64>,
}

impl Serialize for DictionaryReceipt {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !is_wire_mode() {
            return Err(serde::ser::Error::custom(
                "DictionaryReceipt requires numeric wire encoding",
            ));
        }
        let mut map = serializer.serialize_map(Some(4))?;
        match self {
            Self::Dump(receipt) => {
                map.serialize_entry(&0u8, &60u8)?;
                map.serialize_entry(&1u8, &Bin(&receipt.incarnation))?;
                map.serialize_entry(&2u8, &receipt.watermark)?;
                map.serialize_entry(&3u8, &DumpEntries(&receipt.entries))?;
            }
            Self::Touch(receipt) => {
                map.serialize_entry(&0u8, &61u8)?;
                map.serialize_entry(&1u8, &Bin(&receipt.incarnation))?;
                map.serialize_entry(&2u8, &receipt.observed_high)?;
                map.serialize_entry(&3u8, &TouchIds(&receipt.ids))?;
            }
        }
        map.end()
    }
}

struct DumpEntries<'a>(&'a [(u64, String)]);

impl Serialize for DumpEntries<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for (id, name) in self.0 {
            seq.serialize_element(&(id, name))?;
        }
        seq.end()
    }
}

struct TouchIds<'a>(&'a [u64]);

impl Serialize for TouchIds<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for id in self.0 {
            seq.serialize_element(id)?;
        }
        seq.end()
    }
}

impl<'de> Deserialize<'de> for DictionaryReceipt {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !is_wire_mode() {
            return Err(de::Error::custom(
                "DictionaryReceipt requires numeric wire decoding",
            ));
        }
        deserializer.deserialize_map(DictionaryReceiptVisitor {
            kind: None,
            incarnation: None,
            cursor: None,
            payload: None,
        })
    }
}

struct DictionaryReceiptVisitor {
    kind: Option<u64>,
    incarnation: Option<[u8; INC_BYTES]>,
    cursor: Option<u64>,
    payload: Option<PayloadOwned>,
}

enum PayloadOwned {
    Entries(Vec<(u64, String)>),
    Ids(Vec<u64>),
}

impl<'de> Visitor<'de> for DictionaryReceiptVisitor {
    type Value = DictionaryReceipt;

    fn expecting(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("reply record 21 {0:60|61, 1:Inc, 2:W|high, 3:entries|ids}")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut state = self;
        while let Some(key) = map.next_key::<UnsignedMember>()? {
            if key.0 == 3 && state.kind.is_none() {
                return Err(invalid(
                    "dictionary reply member 0 (kind) must precede member 3",
                ));
            }
            match key.0 {
                0 if state.kind.is_none() => state.kind = Some(map.next_value::<u64>()?),
                1 if state.incarnation.is_none() => {
                    let bytes = map.next_value::<Vec<u8>>()?;
                    state.incarnation = Some(inc_from_bytes(bytes)?);
                }
                2 if state.cursor.is_none() => state.cursor = Some(map.next_value::<u64>()?),
                3 if state.payload.is_none() => match state.kind {
                    Some(60) => {
                        let entries = map.next_value_seed(DumpEntriesSeed)?;
                        state.payload = Some(PayloadOwned::Entries(entries));
                    }
                    Some(61) => {
                        let ids = map.next_value_seed(TouchIdsSeed)?;
                        state.payload = Some(PayloadOwned::Ids(ids));
                    }
                    _ => {
                        return Err(invalid("dictionary reply member 0 must be 60 or 61"));
                    }
                },
                _ => {
                    return Err(invalid(
                        "invalid or duplicate dictionary reply member (0..=3)",
                    ))
                }
            }
        }
        let kind = state
            .kind
            .ok_or_else(|| invalid("dictionary reply requires member 0: kind"))?;
        let incarnation = state
            .incarnation
            .ok_or_else(|| invalid("dictionary reply requires member 1: Inc"))?;
        let cursor = state
            .cursor
            .ok_or_else(|| invalid("dictionary reply requires member 2: watermark"))?;
        match (kind, state.payload) {
            (60, Some(PayloadOwned::Entries(entries))) => {
                Ok(DictionaryReceipt::Dump(DictionaryDumpReceipt {
                    incarnation,
                    watermark: cursor,
                    entries: validate_dump_entries(entries)?,
                }))
            }
            (61, Some(PayloadOwned::Ids(ids))) => {
                if ids.len() > MAX_REGISTRATION_NAMES_PER_REQUEST {
                    return Err(invalid(
                        "dictionary touch reply exceeds the per-request id cap (member 3)",
                    ));
                }
                if ids.contains(&0) {
                    return Err(invalid(
                        "dictionary touch reply ids must be nonzero (member 3)",
                    ));
                }
                Ok(DictionaryReceipt::Touch(DictionaryTouchReceipt {
                    incarnation,
                    observed_high: cursor,
                    ids,
                }))
            }
            (_, None) => Err(invalid("dictionary reply requires member 3: payload")),
            _ => Err(invalid(
                "dictionary reply payload does not match member 0 kind",
            )),
        }
    }
}

/// Seed decoding record-21 member 3 for kind 60: `[[F,name]…]`.
struct DumpEntriesSeed;

impl<'de> DeserializeSeed<'de> for DumpEntriesSeed {
    type Value = Vec<(u64, String)>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        struct EntriesVisitor;
        impl<'de> Visitor<'de> for EntriesVisitor {
            type Value = Vec<(u64, String)>;

            fn expecting(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                f.write_str("an array of [F, name] pairs")
            }

            fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut entries = Vec::new();
                while let Some(pair) = seq.next_element::<(u64, String)>()? {
                    entries.push(pair);
                }
                Ok(entries)
            }
        }
        deserializer.deserialize_seq(EntriesVisitor)
    }
}

/// Seed decoding record-21 member 3 for kind 61: `[F…]`.
struct TouchIdsSeed;

impl<'de> DeserializeSeed<'de> for TouchIdsSeed {
    type Value = Vec<u64>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        struct IdsVisitor;
        impl<'de> Visitor<'de> for IdsVisitor {
            type Value = Vec<u64>;

            fn expecting(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                f.write_str("an array of field ids")
            }

            fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut ids = Vec::new();
                while let Some(id) = seq.next_element::<u64>()? {
                    ids.push(id);
                }
                Ok(ids)
            }
        }
        deserializer.deserialize_seq(IdsVisitor)
    }
}

/// Unsigned map key reader; refuses signed, string and byte keys so a
/// legacy named frame can never alias a numeric member.
struct UnsignedMember(u64);

impl<'de> Deserialize<'de> for UnsignedMember {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(UnsignedMemberVisitor)
    }
}

struct UnsignedMemberVisitor;

impl<'de> Visitor<'de> for UnsignedMemberVisitor {
    type Value = UnsignedMember;

    fn expecting(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("an unsigned numeric member key")
    }

    fn visit_u8<E: de::Error>(self, v: u8) -> Result<Self::Value, E> {
        Ok(UnsignedMember(u64::from(v)))
    }

    fn visit_u16<E: de::Error>(self, v: u16) -> Result<Self::Value, E> {
        Ok(UnsignedMember(u64::from(v)))
    }

    fn visit_u32<E: de::Error>(self, v: u32) -> Result<Self::Value, E> {
        Ok(UnsignedMember(u64::from(v)))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
        Ok(UnsignedMember(v))
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Err(invalid("named member key refused"))
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(invalid("signed member key refused"))
    }
}
