//! Reply id 15: repo/DB receipts, keyed by an op-kind member.
//!
//! `{0: op_kind, 1: payload}` where op-kind 0 is DescribeRepo and op-kind 1 is
//! the durability ALTER receipt. Durability tags map the production catalogue
//! spellings: wal_commit 0 buffered / 1 synced; on_wal_retention_exceeded
//! 0 refuse_writes / 1 declare_gap; replication_serve 0 durable /
//! 1 completed_reseed.

use std::fmt;

use serde::de::{self, Visitor};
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
    #[serde(deny_unknown_fields)]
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
    #[serde(deny_unknown_fields)]
    pub(super) struct MirrorAlterRepoDurability {
        pub altered_repo: String,
        pub altered: bool,
        pub durability: RepoDurability,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct MirrorRepoDurability {
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub wal_commit: Option<Option<RepoWalCommit>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub wal_retention_max_bytes: Option<Option<u64>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub on_wal_retention_exceeded: Option<Option<RepoRetentionOverflow>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub replication_serve: Option<Option<RepoReplicationServe>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub changelog_retention_max_age_secs: Option<Option<u64>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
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
numeric_serde_fields!(
    RepoDurability,
    numeric,
    MirrorRepoDurability,
    [
        wal_commit,
        wal_retention_max_bytes,
        on_wal_retention_exceeded,
        replication_serve,
        changelog_retention_max_age_secs,
        changelog_retention_max_bytes
    ]
);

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
