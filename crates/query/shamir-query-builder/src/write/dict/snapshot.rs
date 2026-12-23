//! `DictionarySnapshot` — the BatchOp-60 dump reply payload `{1:Inc, 2:W,
//! 3:[[F,name]…]}` (FK1 §B.2), MessagePack-encoded with the crate's
//! existing `rmp-serde` dependency. The reply's repo is named by the
//! request, so it is carried structurally, not in the wire bytes. Strict:
//! unsigned member keys only, exact members 1/2/3, BIN16 Inc, no trailing
//! bytes.

use serde::de::{self, Deserialize, Deserializer, MapAccess, Visitor};
use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};
use std::fmt;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DictionarySnapshot {
    /// Repo the snapshot belongs to (client-side context, not on the wire).
    pub repo: String,
    /// Opaque BIN16 dictionary-instance token (FK1 §B.1).
    pub inc: [u8; 16],
    /// Largest contiguous prefix watermark within that Inc.
    pub watermark: u64,
    /// Published pairs `[(F, name)]`, sorted by ID in a dump reply.
    pub pairs: Vec<(u64, String)>,
}

#[derive(Debug, Error)]
pub enum SnapshotError {
    #[error(transparent)]
    Encode(#[from] rmp_serde::encode::Error),
    #[error(transparent)]
    Decode(#[from] rmp_serde::decode::Error),
    #[error("trailing bytes after snapshot payload")]
    TrailingBytes,
}

impl DictionarySnapshot {
    /// Encode exactly the reply payload members `{1:Inc, 2:W, 3:pairs}`.
    pub fn encode(&self) -> Result<Vec<u8>, SnapshotError> {
        rmp_serde::to_vec(self).map_err(SnapshotError::Encode)
    }

    /// Strictly decode a reply payload; the repo is supplied by the caller
    /// (the dump request names it). Trailing bytes are refused.
    pub fn decode(repo: impl Into<String>, bytes: &[u8]) -> Result<Self, SnapshotError> {
        let mut cursor = std::io::Cursor::new(bytes);
        let snapshot: DictionarySnapshot =
            Deserialize::deserialize(&mut rmp_serde::Deserializer::new(&mut cursor))?;
        if cursor.position() as usize != bytes.len() {
            return Err(SnapshotError::TrailingBytes);
        }
        let mut snapshot = snapshot;
        snapshot.repo = repo.into();
        Ok(snapshot)
    }
}

impl Serialize for DictionarySnapshot {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry(&1u64, &IncBytes(&self.inc))?;
        map.serialize_entry(&2u64, &self.watermark)?;
        map.serialize_entry(&3u64, &PairsRef(&self.pairs))?;
        map.end()
    }
}

struct IncBytes<'a>(&'a [u8; 16]);

impl Serialize for IncBytes<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(self.0)
    }
}

struct PairsRef<'a>(&'a [(u64, String)]);

impl Serialize for PairsRef<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for (id, name) in self.0 {
            seq.serialize_element(&(id, name.as_str()))?;
        }
        seq.end()
    }
}

impl<'de> Deserialize<'de> for DictionarySnapshot {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = DictionarySnapshot;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a dictionary snapshot payload map")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut inc: Option<[u8; 16]> = None;
                let mut watermark: Option<u64> = None;
                let mut pairs: Option<Vec<(u64, String)>> = None;
                let mut seen = std::collections::BTreeSet::new();
                while let Some(key) = map.next_key::<UnsignedKey>()? {
                    let key = key.0;
                    if !seen.insert(key) {
                        return Err(de::Error::custom("duplicate snapshot member"));
                    }
                    match key {
                        1 => {
                            let inc_bytes = map.next_value::<Inc>()?.0;
                            inc = Some(inc_bytes);
                        }
                        2 => watermark = Some(map.next_value::<u64>()?),
                        3 => pairs = Some(map.next_value::<Vec<(u64, String)>>()?),
                        _ => return Err(de::Error::custom("unknown snapshot member")),
                    }
                }
                Ok(DictionarySnapshot {
                    repo: String::new(),
                    inc: inc.ok_or_else(|| de::Error::missing_field("inc"))?,
                    watermark: watermark.ok_or_else(|| de::Error::missing_field("watermark"))?,
                    pairs: pairs.ok_or_else(|| de::Error::missing_field("pairs"))?,
                })
            }
        }
        deserializer.deserialize_map(V)
    }
}

/// Unsigned-integer-only member key (mirrors the WireFault key rule).
struct UnsignedKey(u64);

impl<'de> Deserialize<'de> for UnsignedKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct KeyVisitor;
        impl<'de> Visitor<'de> for KeyVisitor {
            type Value = UnsignedKey;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an unsigned integer snapshot member key")
            }
            fn visit_u64<E: de::Error>(self, key: u64) -> Result<Self::Value, E> {
                Ok(UnsignedKey(key))
            }
        }
        deserializer.deserialize_u64(KeyVisitor)
    }
}

/// Exactly-BIN16 Inc.
struct Inc([u8; 16]);

impl<'de> Deserialize<'de> for Inc {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct IncVisitor;
        impl<'de> Visitor<'de> for IncVisitor {
            type Value = Inc;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a BIN16 dictionary incarnation")
            }
            fn visit_bytes<E: de::Error>(self, bytes: &[u8]) -> Result<Self::Value, E> {
                bytes
                    .try_into()
                    .map(Inc)
                    .map_err(|_| de::Error::invalid_length(bytes.len(), &"exactly 16 Inc bytes"))
            }
            fn visit_byte_buf<E: de::Error>(self, bytes: Vec<u8>) -> Result<Self::Value, E> {
                self.visit_bytes(&bytes)
            }
        }
        deserializer.deserialize_byte_buf(IncVisitor)
    }
}
