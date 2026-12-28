use serde::{Deserialize, Serialize};

/// Recorded or observed upstream identity: declaration indexes 0/1 on the
/// numeric wire (wire contract: identity keys 0=lineage_id, 1=history_epoch).
/// An unknown member is skipped (success replies gain optional members
/// within one query-version major; a duplicate member id is refused).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeedLineageIdentity {
    pub lineage_id: [u8; 16],
    pub history_epoch: u64,
}

/// Installation progress of a seeded repository (wire contract: numeric
/// variant ids 0 ordinary, 1 installing, 2 complete).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeedInstallationState {
    Ordinary,
    Installing,
    Complete,
}

/// Live repository status row: the enriched 23-field map the producer emits
/// for every stream with a locally resolved repository (`DB/execute/
/// replication_seed/status.rs`). All 23 fields are always present on the
/// wire; absent facts are PRESENT NIL (`Option::None` serializes as `c0`),
/// and the declaration order below IS the numeric member order (0..22).
/// Positions and epochs are u64-EXACT: the typed form writes an exact
/// msgpack uint64, never through `QueryValue`. An unknown member is skipped
/// (success replies gain optional members within one query-version major;
/// a duplicate member id is refused).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeedRepositoryLiveStatus {
    pub db: String,
    pub repo: String,
    pub name: String,
    pub state: String,
    pub subscription_state: String,
    pub status_message: Option<String>,
    pub last_terminal_reason: Option<String>,
    pub recorded_identity: Option<SeedLineageIdentity>,
    pub observed_identity: Option<SeedLineageIdentity>,
    pub upstream_bookmark: Option<u64>,
    pub next_pull_version: Option<u64>,
    pub local_consistent_version: Option<u64>,
    pub certified_gap_first: Option<u64>,
    pub certified_gap_through: Option<u64>,
    pub artifact_digest: Option<String>,
    pub source_db: Option<String>,
    pub source_repo: Option<String>,
    pub source_lineage_id: Option<[u8; 16]>,
    pub source_history_epoch: Option<u64>,
    pub seed_source_version: Option<u64>,
    pub local_baseline_version: Option<u64>,
    pub schema_digest: Option<String>,
    pub installation_state: SeedInstallationState,
}
