//! Reply id 16: the access-control receipt family, keyed by an op-kind member.
//!
//! `{0: op_kind, 1: payload}` where op-kind 0 is the access-control tree and
//! op-kinds 1-3 are the chmod, chown and chgrp acknowledgements. Database,
//! repository, table and group names are object names (strings), never field
//! paths. The resource node is recursive: `children` is present on resource
//! nodes (empty list on leaves) and absent on function nodes, which carry
//! `builtin` instead. Every member is numeric; the structure is strict.

use std::fmt;

use serde::de::{self, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::admin::ResourceRef;
use crate::read::receipts::base::numeric_wire::numeric_serde_fields;
use crate::read::receipts::base::numeric_wire::StrictU8;

/// Reply id 16 payload.
#[derive(Debug, Clone, PartialEq)]
pub enum AccessReceiptDto {
    /// Op-kind 0: the access-control tree.
    AccessTree(AccessTreeReceipt),
    /// Op-kind 1: chmod acknowledgement.
    Chmod(ChmodAckReceipt),
    /// Op-kind 2: chown acknowledgement.
    Chown(ChownAckReceipt),
    /// Op-kind 3: chgrp acknowledgement.
    Chgrp(ChgrpAckReceipt),
}

/// The access acknowledgement op-kinds of reply id 16 (op-kinds 1-3).
#[derive(Debug, Clone, PartialEq)]
pub enum AccessAckReceipt {
    Chmod(ChmodAckReceipt),
    Chown(ChownAckReceipt),
    Chgrp(ChgrpAckReceipt),
}

/// Op-kind 1: chmod acknowledgement (`{0: resource, 1: mode}`).
#[derive(Debug, Clone, PartialEq)]
pub struct ChmodAckReceipt {
    pub resource: ResourceRef,
    pub mode: u16,
}

/// Op-kind 2: chown acknowledgement (`{0: resource, 1: owner}`).
#[derive(Debug, Clone, PartialEq)]
pub struct ChownAckReceipt {
    pub resource: ResourceRef,
    pub owner: u64,
}

/// Op-kind 3: chgrp acknowledgement (`{0: resource, 1: group}`; explicit nil
/// when the group was cleared).
#[derive(Debug, Clone, PartialEq)]
pub struct ChgrpAckReceipt {
    pub resource: ResourceRef,
    pub group: Option<u64>,
}

/// Op-kind 0 payload (`{0: resources, 1: [functions], 2: principals}`).
#[derive(Debug, Clone, PartialEq)]
pub struct AccessTreeReceipt {
    pub resources: AccessTreeNode,
    pub functions: Vec<AccessTreeNode>,
    pub principals: AccessPrincipals,
}

/// One resource or function node (members 0-9).
#[derive(Debug, Clone, PartialEq)]
pub struct AccessTreeNode {
    pub name: String,
    pub kind: String,
    pub owner: u64,
    pub owner_name: Option<Option<String>>,
    pub group: Option<Option<u64>>,
    pub group_name: Option<Option<String>>,
    pub mode: u32,
    pub setuid: bool,
    pub children: Option<Option<Vec<AccessTreeNode>>>,
    pub builtin: Option<Option<bool>>,
}

/// Principals section (`{0: [users], 1: [groups]}`).
#[derive(Debug, Clone, PartialEq)]
pub struct AccessPrincipals {
    pub users: Vec<AccessPrincipal>,
    pub groups: Vec<AccessGroup>,
}

/// One principal (`{0: id, 1: name}`).
#[derive(Debug, Clone, PartialEq)]
pub struct AccessPrincipal {
    pub id: u64,
    pub name: String,
}

/// One group and its members (`{0: id, 1: name, 2: [members]}`).
#[derive(Debug, Clone, PartialEq)]
pub struct AccessGroup {
    pub id: u64,
    pub name: String,
    pub members: Vec<AccessPrincipal>,
}

mod numeric {
    use serde::{Deserialize, Serialize};

    use crate::admin::ResourceRef;

    use super::{AccessGroup, AccessPrincipal, AccessPrincipals, AccessTreeNode};

    #[derive(Serialize, Deserialize)]
    pub(super) struct MirrorAccessTree {
        pub resources: AccessTreeNode,
        pub functions: Vec<AccessTreeNode>,
        pub principals: AccessPrincipals,
    }

    #[derive(Serialize, Deserialize)]
    pub(super) struct MirrorAccessTreeNode {
        pub name: String,
        pub kind: String,
        pub owner: u64,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub owner_name: Option<Option<String>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub group: Option<Option<u64>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub group_name: Option<Option<String>>,
        pub mode: u32,
        pub setuid: bool,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub children: Option<Option<Vec<AccessTreeNode>>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub builtin: Option<Option<bool>>,
    }

    #[derive(Serialize, Deserialize)]
    pub(super) struct MirrorAccessPrincipals {
        pub users: Vec<AccessPrincipal>,
        pub groups: Vec<AccessGroup>,
    }

    #[derive(Serialize, Deserialize)]
    pub(super) struct MirrorAccessPrincipal {
        pub id: u64,
        pub name: String,
    }

    #[derive(Serialize, Deserialize)]
    pub(super) struct MirrorAccessGroup {
        pub id: u64,
        pub name: String,
        pub members: Vec<AccessPrincipal>,
    }

    #[derive(Serialize, Deserialize)]
    pub(super) struct MirrorChmodAck {
        pub resource: ResourceRef,
        pub mode: u16,
    }

    #[derive(Serialize, Deserialize)]
    pub(super) struct MirrorChownAck {
        pub resource: ResourceRef,
        pub owner: u64,
    }

    #[derive(Serialize, Deserialize)]
    pub(super) struct MirrorChgrpAck {
        pub resource: ResourceRef,
        pub group: Option<u64>,
    }
}

numeric_serde_fields!(
    AccessTreeReceipt,
    numeric,
    MirrorAccessTree,
    [resources, functions, principals]
);
numeric_serde_fields!(
    AccessTreeNode,
    numeric,
    MirrorAccessTreeNode,
    [name, kind, owner, owner_name, group, group_name, mode, setuid, children, builtin]
);
numeric_serde_fields!(
    AccessPrincipals,
    numeric,
    MirrorAccessPrincipals,
    [users, groups]
);
numeric_serde_fields!(AccessPrincipal, numeric, MirrorAccessPrincipal, [id, name]);
numeric_serde_fields!(AccessGroup, numeric, MirrorAccessGroup, [id, name, members]);
numeric_serde_fields!(ChmodAckReceipt, numeric, MirrorChmodAck, [resource, mode]);
numeric_serde_fields!(ChownAckReceipt, numeric, MirrorChownAck, [resource, owner]);
numeric_serde_fields!(ChgrpAckReceipt, numeric, MirrorChgrpAck, [resource, group]);

impl Serialize for AccessReceiptDto {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        match self {
            Self::AccessTree(payload) => {
                map.serialize_entry(&0u8, &0u8)?;
                map.serialize_entry(&1u8, payload)?;
            }
            Self::Chmod(payload) => {
                map.serialize_entry(&0u8, &1u8)?;
                map.serialize_entry(&1u8, payload)?;
            }
            Self::Chown(payload) => {
                map.serialize_entry(&0u8, &2u8)?;
                map.serialize_entry(&1u8, payload)?;
            }
            Self::Chgrp(payload) => {
                map.serialize_entry(&0u8, &3u8)?;
                map.serialize_entry(&1u8, payload)?;
            }
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for AccessReceiptDto {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(AccessReceiptVisitor)
    }
}

struct AccessReceiptVisitor;

impl<'de> Visitor<'de> for AccessReceiptVisitor {
    type Value = AccessReceiptDto;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an access receipt with numeric members 0 and 1")
    }

    fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut op_kind: Option<u8> = None;
        let mut payload: Option<AccessReceiptPayload> = None;
        // Unconditional seen-set (#2618): a repeated member id is refused,
        // known or unknown; an UNKNOWN id's whole value is drained with
        // IgnoredAny and skipped (success replies only gain optional members).
        let mut seen: std::collections::BTreeSet<u8> = std::collections::BTreeSet::new();
        while let Some(key) = map.next_key::<StrictU8>()? {
            match key.0 {
                0 if op_kind.is_none() => op_kind = Some(map.next_value::<StrictU8>()?.0),
                1 if payload.is_none() => {
                    let op_kind = op_kind.ok_or_else(|| {
                        de::Error::custom("access receipt op-kind must precede payload")
                    })?;
                    payload = Some(match op_kind {
                        0 => AccessReceiptPayload::AccessTree(map.next_value()?),
                        1 => AccessReceiptPayload::Chmod(map.next_value()?),
                        2 => AccessReceiptPayload::Chown(map.next_value()?),
                        3 => AccessReceiptPayload::Chgrp(map.next_value()?),
                        _ => return Err(de::Error::custom("unknown access receipt op-kind")),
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
                        "invalid or duplicate access receipt member",
                    ));
                }
            }
        }
        match (op_kind, payload) {
            (Some(0), Some(AccessReceiptPayload::AccessTree(value))) => {
                Ok(AccessReceiptDto::AccessTree(value))
            }
            (Some(1), Some(AccessReceiptPayload::Chmod(value))) => {
                Ok(AccessReceiptDto::Chmod(value))
            }
            (Some(2), Some(AccessReceiptPayload::Chown(value))) => {
                Ok(AccessReceiptDto::Chown(value))
            }
            (Some(3), Some(AccessReceiptPayload::Chgrp(value))) => {
                Ok(AccessReceiptDto::Chgrp(value))
            }
            _ => Err(de::Error::custom("incomplete access receipt")),
        }
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Err(E::custom("access receipt must be a map"))
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(E::custom("access receipt must be a map"))
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Err(E::custom("access receipt must be a map"))
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Err(E::custom("access receipt must be a map"))
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Err(E::custom("access receipt must be a map"))
    }

    fn visit_string<E: de::Error>(self, _: String) -> Result<Self::Value, E> {
        Err(E::custom("access receipt must be a map"))
    }

    fn visit_bytes<E: de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
        Err(E::custom("access receipt must be a map"))
    }

    fn visit_byte_buf<E: de::Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
        Err(E::custom("access receipt must be a map"))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Err(E::custom("access receipt must be a map"))
    }

    fn visit_seq<A: de::SeqAccess<'de>>(self, _: A) -> Result<Self::Value, A::Error> {
        Err(de::Error::custom("access receipt must be a map"))
    }
}

enum AccessReceiptPayload {
    AccessTree(AccessTreeReceipt),
    Chmod(ChmodAckReceipt),
    Chown(ChownAckReceipt),
    Chgrp(ChgrpAckReceipt),
}

impl Serialize for AccessAckReceipt {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Chmod(payload) => AccessReceiptDto::Chmod(payload.clone()).serialize(serializer),
            Self::Chown(payload) => AccessReceiptDto::Chown(payload.clone()).serialize(serializer),
            Self::Chgrp(payload) => AccessReceiptDto::Chgrp(payload.clone()).serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for AccessAckReceipt {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match AccessReceiptDto::deserialize(deserializer)? {
            AccessReceiptDto::Chmod(payload) => Ok(Self::Chmod(payload)),
            AccessReceiptDto::Chown(payload) => Ok(Self::Chown(payload)),
            AccessReceiptDto::Chgrp(payload) => Ok(Self::Chgrp(payload)),
            AccessReceiptDto::AccessTree(_) => Err(de::Error::custom(
                "access ack receipt op-kind must be chmod, chown or chgrp",
            )),
        }
    }
}
