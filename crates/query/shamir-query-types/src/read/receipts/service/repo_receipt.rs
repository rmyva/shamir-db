//! Reply id 15: repo/DB receipts, keyed by an op-kind member.
//!
//! `{0: op_kind, 1: payload}` where op-kind 0 is DescribeRepo and op-kind 1 is
//! the durability ALTER receipt. Durability tags map the production catalogue
//! spellings: wal_commit 0 buffered / 1 synced; on_wal_retention_exceeded
//! 0 refuse_writes / 1 declare_gap; replication_serve 0 durable /
//! 1 completed_reseed.

use std::fmt;

use serde::de::{self, IgnoredAny, MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::read::receipts::base::numeric_wire::numeric_serde_fields;
use crate::read::receipts::base::numeric_wire::numeric_u8_enum;
use crate::read::receipts::base::numeric_wire::StrictU8;

/// Reply id 15 payload.
#[derive(Debug, Clone, PartialEq)]
pub enum RepoReceiptDto {
    DescribeRepo(DescribeRepoReceipt),
    AlterRepoDurability(AlterRepoDurabilityReceipt),
}

/// Op-kind 0: DESCRIBE REPO (`{0..7: describe_repo, repo, engine, path,
/// durability, durability_override, lineage_id, history_epoch}`).
#[derive(Debug, Clone, PartialEq)]
pub struct DescribeRepoReceipt {
    pub describe_repo: String,
    pub repo: String,
    pub engine: String,
    pub path: Option<Option<String>>,
    pub durability: RepoDurability,
    pub durability_override: Option<Option<RepoDurability>>,
    pub lineage_id: Option<Option<String>>,
    pub history_epoch: Option<Option<u64>>,
}

/// Op-kind 1: durability ALTER receipt (`{0: altered_repo, 1: altered,
/// 2: durability}`).
#[derive(Debug, Clone, PartialEq)]
pub struct AlterRepoDurabilityReceipt {
    pub altered_repo: String,
    pub altered: bool,
    pub durability: RepoDurability,
}

/// Effective or overridden durability record (`{0..5: wal_commit,
/// wal_retention_max_bytes, on_wal_retention_exceeded, replication_serve,
/// changelog_retention_max_age_secs, changelog_retention_max_bytes}`).
#[derive(Debug, Clone, PartialEq)]
pub struct RepoDurability {
    pub wal_commit: Option<Option<RepoWalCommit>>,
    pub wal_retention_max_bytes: Option<Option<u64>>,
    pub on_wal_retention_exceeded: Option<Option<RepoRetentionOverflow>>,
    pub replication_serve: Option<Option<RepoReplicationServe>>,
    pub changelog_retention_max_age_secs: Option<Option<u64>>,
    pub changelog_retention_max_bytes: Option<Option<u64>>,
}

/// WAL commit tier; tags 0 buffered, 1 synced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoWalCommit {
    Buffered,
    Synced,
}

/// WAL retention overflow action; tags 0 refuse_writes, 1 declare_gap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoRetentionOverflow {
    RefuseWrites,
    DeclareGap,
}

/// Replication serve mode; tags 0 durable, 1 completed_reseed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoReplicationServe {
    Durable,
    CompletedReseed,
}

numeric_u8_enum!(RepoWalCommit, Buffered => 0, Synced => 1);
numeric_u8_enum!(
    RepoRetentionOverflow,
    RefuseWrites => 0,
    DeclareGap => 1
);
numeric_u8_enum!(
    RepoReplicationServe,
    Durable => 0,
    CompletedReseed => 1
);

mod numeric {
    use serde::{Deserialize, Serialize};

    use super::{RepoDurability, RepoReplicationServe, RepoRetentionOverflow, RepoWalCommit};

    #[derive(Serialize, Deserialize)]
    pub(super) struct MirrorDescribeRepo {
        pub describe_repo: String,
        pub repo: String,
        pub engine: String,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub path: Option<Option<String>>,
        pub durability: RepoDurability,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub durability_override: Option<Option<RepoDurability>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub lineage_id: Option<Option<String>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub history_epoch: Option<Option<u64>>,
    }

    #[derive(Serialize, Deserialize)]
    pub(super) struct MirrorAlterRepoDurability {
        pub altered_repo: String,
        pub altered: bool,
        pub durability: RepoDurability,
    }

    #[derive(Serialize)]
    pub(super) struct MirrorRepoDurability {
        #[serde(skip_serializing_if = "Option::is_none")]
        pub wal_commit: Option<Option<RepoWalCommit>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub wal_retention_max_bytes: Option<Option<u64>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub on_wal_retention_exceeded: Option<Option<RepoRetentionOverflow>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub replication_serve: Option<Option<RepoReplicationServe>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub changelog_retention_max_age_secs: Option<Option<u64>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub changelog_retention_max_bytes: Option<Option<u64>>,
    }
}

numeric_serde_fields!(
    DescribeRepoReceipt,
    numeric,
    MirrorDescribeRepo,
    [
        describe_repo,
        repo,
        engine,
        path,
        durability,
        durability_override,
        lineage_id,
        history_epoch
    ]
);
numeric_serde_fields!(
    AlterRepoDurabilityReceipt,
    numeric,
    MirrorAlterRepoDurability,
    [altered_repo, altered, durability]
);
impl Serialize for RepoDurability {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        numeric::MirrorRepoDurability {
            wal_commit: self.wal_commit,
            wal_retention_max_bytes: self.wal_retention_max_bytes,
            on_wal_retention_exceeded: self.on_wal_retention_exceeded,
            replication_serve: self.replication_serve,
            changelog_retention_max_age_secs: self.changelog_retention_max_age_secs,
            changelog_retention_max_bytes: self.changelog_retention_max_bytes,
        }
        .serialize(serializer)
    }
}

struct DurabilityMember(u64);

impl<'de> Deserialize<'de> for DurabilityMember {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Unsigned;
        impl Visitor<'_> for Unsigned {
            type Value = DurabilityMember;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an unsigned durability member id")
            }

            fn visit_u64<E: de::Error>(self, id: u64) -> Result<Self::Value, E> {
                Ok(DurabilityMember(id))
            }
        }
        deserializer.deserialize_any(Unsigned)
    }
}

impl<'de> Deserialize<'de> for RepoDurability {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct DurabilityVisitor;
        impl<'de> Visitor<'de> for DurabilityVisitor {
            type Value = RepoDurability;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a numeric repository durability map")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut value = RepoDurability {
                    wal_commit: None,
                    wal_retention_max_bytes: None,
                    on_wal_retention_exceeded: None,
                    replication_serve: None,
                    changelog_retention_max_age_secs: None,
                    changelog_retention_max_bytes: None,
                };
                let mut seen = shamir_collections::TSet::default();
                while let Some(DurabilityMember(id)) = map.next_key()? {
                    if !seen.insert(id) {
                        return Err(de::Error::custom("duplicate durability member"));
                    }
                    // A present nil must remain distinct from an omitted member.
                    match id {
                        0 => value.wal_commit = Some(map.next_value()?),
                        1 => value.wal_retention_max_bytes = Some(map.next_value()?),
                        2 => value.on_wal_retention_exceeded = Some(map.next_value()?),
                        3 => value.replication_serve = Some(map.next_value()?),
                        4 => value.changelog_retention_max_age_secs = Some(map.next_value()?),
                        5 => value.changelog_retention_max_bytes = Some(map.next_value()?),
                        _ => {
                            let _: IgnoredAny = map.next_value()?;
                        }
                    }
                }
                Ok(value)
            }
        }
        deserializer.deserialize_map(DurabilityVisitor)
    }
}

impl Serialize for RepoReceiptDto {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        match self {
            Self::DescribeRepo(payload) => {
                map.serialize_entry(&0u8, &0u8)?;
                map.serialize_entry(&1u8, payload)?;
            }
            Self::AlterRepoDurability(payload) => {
                map.serialize_entry(&0u8, &1u8)?;
                map.serialize_entry(&1u8, payload)?;
            }
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for RepoReceiptDto {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(RepoReceiptVisitor)
    }
}

struct RepoReceiptVisitor;

impl<'de> Visitor<'de> for RepoReceiptVisitor {
    type Value = RepoReceiptDto;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a repo receipt with numeric members 0 and 1")
    }

    fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut op_kind: Option<u8> = None;
        let mut payload: Option<RepoReceiptPayload> = None;
        // Unconditional seen-set (#2618): a repeated member id is refused,
        // known or unknown; an UNKNOWN id's whole value is drained with
        // IgnoredAny and skipped (success replies only gain optional members).
        let mut seen: std::collections::BTreeSet<u8> = std::collections::BTreeSet::new();
        while let Some(key) = map.next_key::<StrictU8>()? {
            match key.0 {
                0 if op_kind.is_none() => op_kind = Some(map.next_value::<StrictU8>()?.0),
                1 if payload.is_none() => {
                    let op_kind = op_kind.ok_or_else(|| {
                        de::Error::custom("repo receipt op-kind must precede payload")
                    })?;
                    payload = Some(match op_kind {
                        0 => RepoReceiptPayload::DescribeRepo(map.next_value()?),
                        1 => RepoReceiptPayload::AlterRepoDurability(map.next_value()?),
                        _ => return Err(de::Error::custom("unknown repo receipt op-kind")),
                    });
                }
                other if other != 0 && other != 1 && seen.insert(other) => {
                    // Old code refused any id outside {0, 1} (and let the
                    // `_` arm swallow duplicates by last-won silence); the
                    // compatibility contract now skips an unknown member's
                    // value while still refusing a repeated id.
                    let _: serde::de::IgnoredAny = map.next_value()?;
                }
                _ => {
                    return Err(de::Error::custom(
                        "invalid or duplicate repo receipt member",
                    ));
                }
            }
        }
        match (op_kind, payload) {
            (Some(0), Some(RepoReceiptPayload::DescribeRepo(value))) => {
                Ok(RepoReceiptDto::DescribeRepo(value))
            }
            (Some(1), Some(RepoReceiptPayload::AlterRepoDurability(value))) => {
                Ok(RepoReceiptDto::AlterRepoDurability(value))
            }
            _ => Err(de::Error::custom("incomplete repo receipt")),
        }
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Err(E::custom("repo receipt must be a map"))
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(E::custom("repo receipt must be a map"))
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Err(E::custom("repo receipt must be a map"))
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Err(E::custom("repo receipt must be a map"))
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Err(E::custom("repo receipt must be a map"))
    }

    fn visit_string<E: de::Error>(self, _: String) -> Result<Self::Value, E> {
        Err(E::custom("repo receipt must be a map"))
    }

    fn visit_bytes<E: de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
        Err(E::custom("repo receipt must be a map"))
    }

    fn visit_byte_buf<E: de::Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
        Err(E::custom("repo receipt must be a map"))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Err(E::custom("repo receipt must be a map"))
    }

    fn visit_seq<A: de::SeqAccess<'de>>(self, _: A) -> Result<Self::Value, A::Error> {
        Err(de::Error::custom("repo receipt must be a map"))
    }
}

enum RepoReceiptPayload {
    DescribeRepo(DescribeRepoReceipt),
    AlterRepoDurability(AlterRepoDurabilityReceipt),
}
