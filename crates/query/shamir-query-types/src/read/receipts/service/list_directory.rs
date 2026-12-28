//! Reply id 26: the list directory family (Users, Functions, Validators,
//! FunctionFolders), plus reply id 17 op-kind 1 (ListValidators bindings).
//!
//! `{0: target, 1: [entry]}` where target is the `ListOp` numeric variant tag:
//! 4 Users, 5 Functions, 6 Validators, 7 FunctionFolders. Entries are object
//! names and kinds, never field paths.

use std::fmt;

use serde::de::{self, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::read::receipts::base::numeric_wire::numeric_serde_fields;
use crate::read::receipts::base::numeric_wire::StrictU8;

/// Reply id 26 payload.
#[derive(Debug, Clone, PartialEq)]
pub enum ListDirectoryReceipt {
    Users(Vec<UserDirectoryEntry>),
    Functions(Vec<FunctionDirectoryEntry>),
    Validators(Vec<ValidatorDirectoryEntry>),
    FunctionFolders(Vec<String>),
}

/// Users directory entry (`{0: name, 1: principal64, 2: superuser, 3: database?}`).
#[derive(Debug, Clone, PartialEq)]
pub struct UserDirectoryEntry {
    pub name: String,
    pub principal64: u64,
    pub superuser: bool,
    pub database: Option<Option<String>>,
}

/// Functions directory entry (`{0: name, 1: kind}`).
#[derive(Debug, Clone, PartialEq)]
pub struct FunctionDirectoryEntry {
    pub name: String,
    pub kind: String,
}

/// Validators directory entry (`{0: id, 1: name, 2: kind, 3: [bound_in]}`).
#[derive(Debug, Clone, PartialEq)]
pub struct ValidatorDirectoryEntry {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub bound_in: Vec<String>,
}

/// Reply id 17 op-kind 1 payload: `{0: [binding], 1: table}`.
#[derive(Debug, Clone, PartialEq)]
pub struct ListValidatorsReceipt {
    pub validators: Vec<ValidatorBindingRow>,
    pub table: String,
}

/// One validator binding row (`{0: validator_id, 1: priority}`).
#[derive(Debug, Clone, PartialEq)]
pub struct ValidatorBindingRow {
    pub validator_id: String,
    pub priority: u16,
}

mod numeric {
    use serde::{Deserialize, Serialize};

    #[derive(Serialize, Deserialize)]
    pub(super) struct MirrorUserDirectoryEntry {
        pub name: String,
        pub principal64: u64,
        pub superuser: bool,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub database: Option<Option<String>>,
    }

    #[derive(Serialize, Deserialize)]
    pub(super) struct MirrorFunctionDirectoryEntry {
        pub name: String,
        pub kind: String,
    }

    #[derive(Serialize, Deserialize)]
    pub(super) struct MirrorValidatorDirectoryEntry {
        pub id: String,
        pub name: String,
        pub kind: String,
        pub bound_in: Vec<String>,
    }

    #[derive(Serialize, Deserialize)]
    pub(super) struct MirrorListValidators {
        pub validators: Vec<super::ValidatorBindingRow>,
        pub table: String,
    }

    #[derive(Serialize, Deserialize)]
    pub(super) struct MirrorValidatorBindingRow {
        pub validator_id: String,
        pub priority: u16,
    }
}

numeric_serde_fields!(
    UserDirectoryEntry,
    numeric,
    MirrorUserDirectoryEntry,
    [name, principal64, superuser, database]
);
numeric_serde_fields!(
    FunctionDirectoryEntry,
    numeric,
    MirrorFunctionDirectoryEntry,
    [name, kind]
);
numeric_serde_fields!(
    ValidatorDirectoryEntry,
    numeric,
    MirrorValidatorDirectoryEntry,
    [id, name, kind, bound_in]
);
numeric_serde_fields!(
    ListValidatorsReceipt,
    numeric,
    MirrorListValidators,
    [validators, table]
);
numeric_serde_fields!(
    ValidatorBindingRow,
    numeric,
    MirrorValidatorBindingRow,
    [validator_id, priority]
);

impl Serialize for ListDirectoryReceipt {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        match self {
            Self::Users(entries) => {
                map.serialize_entry(&0u8, &4u8)?;
                map.serialize_entry(&1u8, entries)?;
            }
            Self::Functions(entries) => {
                map.serialize_entry(&0u8, &5u8)?;
                map.serialize_entry(&1u8, entries)?;
            }
            Self::Validators(entries) => {
                map.serialize_entry(&0u8, &6u8)?;
                map.serialize_entry(&1u8, entries)?;
            }
            Self::FunctionFolders(entries) => {
                map.serialize_entry(&0u8, &7u8)?;
                map.serialize_entry(&1u8, entries)?;
            }
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for ListDirectoryReceipt {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(ListDirectoryVisitor)
    }
}

struct ListDirectoryVisitor;

impl<'de> Visitor<'de> for ListDirectoryVisitor {
    type Value = ListDirectoryReceipt;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a list directory receipt with numeric members 0 and 1")
    }

    fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut tag: Option<u8> = None;
        let mut payload: Option<ListDirectoryPayload> = None;
        // Unconditional seen-set (#2618): a repeated member id is refused,
        // known or unknown; an UNKNOWN id's whole value is drained with
        // IgnoredAny and skipped (success replies only gain optional members).
        let mut seen: std::collections::BTreeSet<u8> = std::collections::BTreeSet::new();
        while let Some(key) = map.next_key::<StrictU8>()? {
            match key.0 {
                0 if tag.is_none() => tag = Some(map.next_value::<StrictU8>()?.0),
                1 if payload.is_none() => {
                    let tag = tag.ok_or_else(|| {
                        de::Error::custom("list directory target must precede entries")
                    })?;
                    payload = Some(match tag {
                        4 => ListDirectoryPayload::Users(map.next_value()?),
                        5 => ListDirectoryPayload::Functions(map.next_value()?),
                        6 => ListDirectoryPayload::Validators(map.next_value()?),
                        7 => ListDirectoryPayload::FunctionFolders(map.next_value()?),
                        _ => return Err(de::Error::custom("unknown list directory target")),
                    });
                }
                other if other != 0 && other != 1 && seen.insert(other) => {
                    // Old code refused any id outside {0, 1}; the
                    // compatibility contract now skips an unknown member's
                    // value while still refusing a repeated id.
                    let _: de::IgnoredAny = map.next_value()?;
                }
                _ => {
                    return Err(de::Error::custom(
                        "invalid or duplicate list directory member",
                    ));
                }
            }
        }
        match (tag, payload) {
            (Some(4), Some(ListDirectoryPayload::Users(entries))) => {
                Ok(ListDirectoryReceipt::Users(entries))
            }
            (Some(5), Some(ListDirectoryPayload::Functions(entries))) => {
                Ok(ListDirectoryReceipt::Functions(entries))
            }
            (Some(6), Some(ListDirectoryPayload::Validators(entries))) => {
                Ok(ListDirectoryReceipt::Validators(entries))
            }
            (Some(7), Some(ListDirectoryPayload::FunctionFolders(entries))) => {
                Ok(ListDirectoryReceipt::FunctionFolders(entries))
            }
            _ => Err(de::Error::custom("incomplete list directory receipt")),
        }
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Err(E::custom("list directory receipt must be a map"))
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(E::custom("list directory receipt must be a map"))
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Err(E::custom("list directory receipt must be a map"))
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Err(E::custom("list directory receipt must be a map"))
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Err(E::custom("list directory receipt must be a map"))
    }

    fn visit_string<E: de::Error>(self, _: String) -> Result<Self::Value, E> {
        Err(E::custom("list directory receipt must be a map"))
    }

    fn visit_bytes<E: de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
        Err(E::custom("list directory receipt must be a map"))
    }

    fn visit_byte_buf<E: de::Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
        Err(E::custom("list directory receipt must be a map"))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Err(E::custom("list directory receipt must be a map"))
    }

    fn visit_seq<A: de::SeqAccess<'de>>(self, _: A) -> Result<Self::Value, A::Error> {
        Err(de::Error::custom("list directory receipt must be a map"))
    }
}

enum ListDirectoryPayload {
    Users(Vec<UserDirectoryEntry>),
    Functions(Vec<FunctionDirectoryEntry>),
    Validators(Vec<ValidatorDirectoryEntry>),
    FunctionFolders(Vec<String>),
}
