//! Wire-mode serializer and strict decoder for the supported `DbRequest` slice.

use serde::de::{DeserializeSeed, MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize};
use std::fmt;

use crate::batch::BatchRequest;
use crate::wire::codec::{IndexedKeys, StrictIds};
use crate::wire::db_message::DbRequest;

/// Variants outside the current root-wire conversion slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DbRequestWireError {
    /// This spike converts only Ping and Execute.
    NotConvertedInSpike,
}

impl std::fmt::Display for DbRequestWireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotConvertedInSpike => {
                f.write_str("DbRequest variant not converted in wire spike")
            }
        }
    }
}

#[derive(Serialize)]
struct ExecutePayload<'a> {
    query_version: u32,
    db: &'a str,
    batch: &'a BatchRequest,
}

struct IndexedExecutePayload<'a>(ExecutePayload<'a>);

impl Serialize for IndexedExecutePayload<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(IndexedKeys(serializer))
    }
}

fn default_query_version() -> u32 {
    0
}

/// Emit only supported root variants with their declaration-order identifier.
pub fn serialize<S: serde::Serializer>(
    request: &DbRequest,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match request {
        DbRequest::Ping => {
            let mut map = serializer.serialize_map(Some(1))?;
            map.serialize_entry(&0u64, &())?;
            map.end()
        }
        DbRequest::Execute {
            query_version,
            db,
            batch,
        } => {
            let mut map = serializer.serialize_map(Some(1))?;
            map.serialize_entry(
                &2u64,
                &IndexedExecutePayload(ExecutePayload {
                    query_version: *query_version,
                    db,
                    batch,
                }),
            )?;
            map.end()
        }
        _ => Err(serde::ser::Error::custom(
            DbRequestWireError::NotConvertedInSpike,
        )),
    }
}

/// Decode only Ping and Execute; all other root identifiers are rejected.
pub fn deserialize<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<DbRequest, D::Error> {
    struct RootVisitor;
    impl<'de> Visitor<'de> for RootVisitor {
        type Value = DbRequest;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an indexed DbRequest enum")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<DbRequest, A::Error> {
            let id = map
                .next_key_seed(UnsignedIdSeed)?
                .ok_or_else(|| serde::de::Error::custom("missing DbRequest variant id"))?;
            let request = match id {
                0 => {
                    map.next_value::<()>()?;
                    DbRequest::Ping
                }
                2 => {
                    let payload = map.next_value_seed(IndexedPayloadSeed)?;
                    DbRequest::Execute {
                        query_version: payload.query_version,
                        db: payload.db,
                        batch: payload.batch,
                    }
                }
                _ => {
                    return Err(serde::de::Error::custom(
                        "DbRequest variant not converted in wire spike",
                    ))
                }
            };
            if map.next_key::<serde::de::IgnoredAny>()?.is_some() {
                return Err(serde::de::Error::custom(
                    "wire enum map must contain exactly one entry",
                ));
            }
            Ok(request)
        }
    }
    struct UnsignedIdSeed;
    impl<'de> DeserializeSeed<'de> for UnsignedIdSeed {
        type Value = u64;
        fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<u64, D::Error> {
            struct IdVisitor;
            impl<'de> Visitor<'de> for IdVisitor {
                type Value = u64;
                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("an unsigned enum id")
                }
                fn visit_u8<E: serde::de::Error>(self, id: u8) -> Result<u64, E> {
                    Ok(u64::from(id))
                }
                fn visit_u16<E: serde::de::Error>(self, id: u16) -> Result<u64, E> {
                    Ok(u64::from(id))
                }
                fn visit_u32<E: serde::de::Error>(self, id: u32) -> Result<u64, E> {
                    Ok(u64::from(id))
                }
                fn visit_u64<E: serde::de::Error>(self, id: u64) -> Result<u64, E> {
                    Ok(id)
                }
                fn visit_i8<E: serde::de::Error>(self, _: i8) -> Result<u64, E> {
                    Err(E::custom("wire identifier must be unsigned"))
                }
                fn visit_i16<E: serde::de::Error>(self, _: i16) -> Result<u64, E> {
                    Err(E::custom("wire identifier must be unsigned"))
                }
                fn visit_i32<E: serde::de::Error>(self, _: i32) -> Result<u64, E> {
                    Err(E::custom("wire identifier must be unsigned"))
                }
                fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<u64, E> {
                    Err(E::custom("wire identifier must be unsigned"))
                }
                fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<u64, E> {
                    Err(E::custom("wire identifier must be unsigned"))
                }
                fn visit_string<E: serde::de::Error>(self, _: String) -> Result<u64, E> {
                    Err(E::custom("wire identifier must be unsigned"))
                }
            }
            d.deserialize_any(IdVisitor)
        }
    }
    struct IndexedPayloadSeed;
    #[derive(Deserialize)]
    struct Payload {
        #[serde(default = "default_query_version")]
        query_version: u32,
        db: String,
        batch: BatchRequest,
    }
    impl<'de> DeserializeSeed<'de> for IndexedPayloadSeed {
        type Value = Payload;
        fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Payload, D::Error> {
            Payload::deserialize(StrictIds::new(d))
        }
    }
    deserializer.deserialize_any(RootVisitor)
}
