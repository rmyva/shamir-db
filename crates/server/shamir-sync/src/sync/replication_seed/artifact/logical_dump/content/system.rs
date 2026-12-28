use serde::{Deserialize, Serialize};
use shamir_query_types::admin::Retention;

use super::values::LogicalValue;

/// Portable database row projection. Only the explicitly listed logical
/// settings are in scope; credentials, users/roles tables and replication
/// metadata do not have representable variants.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DatabaseItem {
    pub name: String,
    pub owner: Option<String>,
    pub group: Option<String>,
    pub mode: u16,
    pub settings: Vec<SettingItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingItem {
    pub key: SettingKey,
    pub value: LogicalValue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SettingKey {
    RootMeta,
    FunctionNamespaceMeta,
    /// The `compiler://` ACL; older importers refuse an artifact that has it.
    CompilerMeta,
}

/// Portable repository configuration; physical locations and lineage are
/// intentionally absent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepositoryItem {
    pub name: String,
    pub engine: RepositoryEngine,
    pub durability: Durability,
    pub owner: Option<String>,
    pub group: Option<String>,
    pub mode: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RepositoryEngine {
    InMemory,
    Fjall,
    Hybrid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Durability {
    Default,
    Durable,
    Relaxed,
}

/// The buffer configuration beyond the TTL, as stored: the sizing and aging
/// of the read cache. The former write-back `flush_*` members were removed
/// because no dump needs them (a delayed write does not exist on this path);
/// an artifact still carrying them is refused with serde's unknown-field
/// error naming the key, like any member an older importer never knew.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TableBufferSettings {
    pub max_bytes: u64,
    pub max_entries: u64,
}

/// Table configuration includes its buffer configuration and history retention
/// verbatim and no buffer cache.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TableItem {
    pub repository: String,
    pub name: String,
    pub enable_indexes: bool,
    pub schema_version: u64,
    pub schema: LogicalValue,
    pub schema_validator: Option<String>,
    pub buffer_ttl_ms: Option<u64>,
    /// Absent when the table has no stored buffer configuration or
    /// `buffer_ttl_ms` alone says it (the other members at their defaults), so
    /// such artifacts keep the earlier bytes; older importers refuse an
    /// artifact that has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buffer_settings: Option<TableBufferSettings>,
    /// Absent when the table has no stored policy, so such artifacts keep the
    /// earlier bytes; older importers refuse an artifact that has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retention: Option<Retention>,
    pub owner: Option<String>,
    pub group: Option<String>,
    pub mode: u16,
}
