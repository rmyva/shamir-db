//! The operator state snapshot ([`crate::wire::DbResponse::Status`]):
//! boot stamp, replication role and per-repository durability / WAL state.

use serde::{Deserialize, Serialize};

use crate::durability::DurabilityOverride;

/// Boot-time format-stamp observation, mirrored from the
/// replication owner's `StampOutcome` (six variants, names kept in
/// sync by hand — the owner's enum is not re-exported across the
/// layer boundary). Captured BY THE LAUNCHER AT BOOT via the on-disk
/// stamp `inspect` while the boot lock was held; NOT the bare
/// getter's outcome-only value and NOT a process constant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusStampOutcome {
    /// Stamp written into an empty directory.
    Created,
    /// Stampless data adopted at the base epoch.
    Adopted,
    /// Valid stamp, current epoch, nothing rewritten.
    Unchanged,
    /// `last_opened_by` rewritten (binary version changed).
    VersionUpdated,
    /// Inspect on a stampless directory.
    InspectedStampless,
    /// Inspect on an older-epoch directory.
    InspectedOlder,
}

/// Replication role, derived from the node's configured mode at
/// launch. `Follower` means this node follows a leader; `Unknown`
/// covers any configuration the launcher could not map (including
/// replication disabled).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusRole {
    /// This node follows a leader.
    Follower,
    /// Role could not be determined (no configured mode / unknown
    /// configuration).
    Unknown,
}

/// One replication observation from the exported snapshot.
///
/// `gap_versions_merged` is a MERGED, NON-AUTHORITATIVE aggregate:
/// the exporter cannot distinguish per-source gaps, and no
/// timestamp plumbing exists, so `age` is ALWAYS `None` (`unknown`)
/// — consumers must never present it as lag against a specific
/// leader. `receipt_age_ns` is the age of the last durable
/// observation receipt when one is available — a durable write
/// observation, not necessarily a pull.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct StatusReplication {
    /// Database name.
    pub db: String,
    /// Repository name.
    pub repo: String,
    /// Merged non-authoritative gap aggregate per repository (see
    /// the type docs for the caveat).
    pub gap_versions_merged: u64,
    /// Always `None` (`unknown`): no timestamp plumbing exists.
    pub age: Option<u64>,
    /// Nanoseconds since the last durable observation receipt, when
    /// available. This is the receipt age of a durable observation, not
    /// necessarily the age of a pull.
    pub receipt_age_ns: Option<u64>,
}

/// WAL watermark / pending / commit telemetry for one repository,
/// with the semantics of `durability_export.rs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct StatusWal {
    /// `true` when the WAL backend is the in-memory backend.
    pub backend_mem: bool,
    /// Current WAL watermark.
    pub watermark_w: u64,
    /// Highest version recoverable from the WAL after a crash.
    pub recoverable_through: u64,
    /// Span between the current watermark and the highest version
    /// recoverable from the WAL (`watermark_w - recoverable_through`) —
    /// a bound, NOT the actual number of unflushed records.
    pub pending_versions: u64,
    /// First pending version, when any exist.
    pub first_pending_version: Option<u64>,
    /// Age in nanoseconds of the first pending version, when known.
    pub first_pending_age_ns: Option<u64>,
    /// Number of `sync_now` calls.
    pub sync_now_calls: u64,
    /// Number of sync rounds run.
    pub sync_rounds: u64,
    /// Number of syncs coalesced away.
    pub sync_coalesced: u64,
    /// Number of sync errors.
    pub sync_errors: u64,
    /// Total sync duration in nanoseconds.
    pub sync_duration_ns: u64,
}

/// Effective vs stored durability for one repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct StatusRepository {
    /// Database name.
    pub db: String,
    /// Repository name.
    pub repo: String,
    /// The durability override actually in force.
    pub effective: DurabilityOverride,
    /// The override as stored (may differ from `effective`); `None`
    /// when nothing is stored.
    pub stored: Option<DurabilityOverride>,
    /// WAL telemetry for this repository.
    pub wal: StatusWal,
}

/// Operator state snapshot ([`crate::wire::DbResponse::Status`]). Built from the
/// launcher's boot capture (server version, on-disk format epoch, boot
/// stamp outcome, configured node id, configured role), the replication
/// owner's process-global observations, each open repository's live
/// durability / WAL telemetry, and ONE stored durability-override
/// catalogue read of the RUNNING system store — that catalogue read
/// happens at REQUEST time, so `status` (and `version show`, which reads
/// the same snapshot) can fail with a typed code when it fails; only the
/// boot stamp is never reread.
///
/// The reply is capped like the batch path: the encoded `DbResponse` is
/// measured once and refused whole with `result_too_large` when it
/// exceeds the server's result-size limit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct OperatorStatus {
    /// Server binary version string.
    pub server_version: String,
    /// On-disk format epoch observed by the launcher at boot.
    pub format_epoch: u64,
    /// Boot-time stamp outcome observed by the launcher at boot.
    pub stamp_outcome: StatusStampOutcome,
    /// Monotonic uptime in milliseconds.
    pub uptime_ms: u64,
    /// Replication role from the node's configured mode at launch.
    pub role: StatusRole,
    /// Stable node id, when one is configured.
    pub node_id: Option<String>,
    /// Per-repository replication observations (merged, non-
    /// authoritative — see [`StatusReplication`]).
    pub replication: Vec<StatusReplication>,
    /// Per-repository durability / WAL state.
    pub repositories: Vec<StatusRepository>,
}
