//! The per-repo durability policy value type (PR1 Chunk B + amendment B3).
//!
//! Carried as a shared `Arc<ArcSwap<…>>` field on `RepoInstance`, installed
//! before recovery and admission. Configured and backend-effective tiers
//! travel together in the same policy snapshot.

use shamir_query_types::{ReplicationServe, RetentionOverflow, WalCommitTier};

mod recoverability_coverage;
mod recovered_open;
mod replication_page;
pub use recovered_open::{
    checkpoint_allocation_floor as checkpoint_allocation_floor_for, install_empty_coverage,
};
pub use replication_page::read_replication_page;
mod segment_bytes;
// Test-only seam: re-exported publicly (feature/test gated) in mod.rs.
pub use recoverability_coverage::RecoverabilityCoverage;
pub use segment_bytes::effective_wal_segment_bytes;

/// Default WAL retention budget: 1 GiB.
pub const DEFAULT_WAL_RETENTION_MAX_BYTES: u64 = 1024 * 1024 * 1024;

/// Default age limit of the changefeed journal: 7 days.
pub const DEFAULT_CHANGELOG_RETENTION_MAX_AGE_SECS: u64 = 7 * 24 * 60 * 60;

/// Default size limit of the changefeed journal: 1 GiB.
pub const DEFAULT_CHANGELOG_RETENTION_MAX_BYTES: u64 = 1024 * 1024 * 1024;

/// Per-repo durability policy.
///
/// `wal_commit` retains the configured tier for telemetry; the commit seam
/// consumes `effective_wal_commit` from the same snapshot.
/// The retention fields are consumed by runtime enforcement.
/// `replication_serve` is consumed by the replication bound (`durable`
/// clamps to the recoverability prefix; `completed_reseed` serves past it
/// and pays a reseed on unclean restart).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct DurabilityPolicy {
    wal_commit: WalCommitTier,
    effective_wal_commit: WalCommitTier,
    wal_retention_max_bytes: u64,
    on_wal_retention_exceeded: RetentionOverflow,
    replication_serve: ReplicationServe,
    changelog_retention_max_age_secs: u64,
    changelog_retention_max_bytes: u64,
}

impl DurabilityPolicy {
    /// Explicit constructor. `Default` is buffered / 1 GiB / refuse-writes /
    /// durable serving.
    #[must_use]
    pub const fn new(
        wal_commit: WalCommitTier,
        wal_retention_max_bytes: u64,
        on_wal_retention_exceeded: RetentionOverflow,
        replication_serve: ReplicationServe,
    ) -> Self {
        Self {
            wal_commit,
            effective_wal_commit: wal_commit,
            wal_retention_max_bytes,
            on_wal_retention_exceeded,
            replication_serve,
            changelog_retention_max_age_secs: DEFAULT_CHANGELOG_RETENTION_MAX_AGE_SECS,
            changelog_retention_max_bytes: DEFAULT_CHANGELOG_RETENTION_MAX_BYTES,
        }
    }

    /// Replace the limits of the changefeed journal.
    #[must_use]
    pub const fn with_changelog_retention(mut self, max_age_secs: u64, max_bytes: u64) -> Self {
        self.changelog_retention_max_age_secs = max_age_secs;
        self.changelog_retention_max_bytes = max_bytes;
        self
    }

    /// Journal events older than this are cut.
    #[must_use]
    pub const fn changelog_retention_max_age_secs(&self) -> u64 {
        self.changelog_retention_max_age_secs
    }

    /// Hard limit of the journal; the oldest events are cut past it.
    #[must_use]
    pub const fn changelog_retention_max_bytes(&self) -> u64 {
        self.changelog_retention_max_bytes
    }

    /// Configured tier, retained even when the backend has a Mem WAL.
    #[must_use]
    pub const fn wal_commit(&self) -> WalCommitTier {
        self.wal_commit
    }

    /// Backend-effective tier read by the commit seam.
    #[must_use]
    pub const fn effective_wal_commit(&self) -> WalCommitTier {
        self.effective_wal_commit
    }

    pub fn for_wal_backend(mut self, file_wal: bool) -> Self {
        self.effective_wal_commit = if file_wal {
            self.wal_commit
        } else {
            WalCommitTier::Buffered
        };
        self
    }

    /// WAL retention budget in bytes. **Consumed in PR2** (retention
    /// enforcement); exposed now so the wiring is stable.
    #[must_use]
    pub const fn wal_retention_max_bytes(&self) -> u64 {
        self.wal_retention_max_bytes
    }

    /// Action when the retention budget is exceeded. **Consumed in PR2**;
    /// exposed now so the wiring is stable.
    #[must_use]
    pub const fn on_wal_retention_exceeded(&self) -> RetentionOverflow {
        self.on_wal_retention_exceeded
    }

    /// What a replication pull may serve past the WAL's durability boundary
    /// (config key `durability.replication_serve`). `durable` (the default)
    /// clamps to `R`; `completed_reseed` serves the completed prefix and
    /// pays a history-epoch bump (reseed) after an unclean restart.
    #[must_use]
    pub const fn replication_serve(&self) -> ReplicationServe {
        self.replication_serve
    }
}

impl Default for DurabilityPolicy {
    /// `Buffered` commit tier, 1 GiB retention budget, refuse writes on
    /// overflow, durable-only replication serving.
    fn default() -> Self {
        Self::new(
            WalCommitTier::Buffered,
            DEFAULT_WAL_RETENTION_MAX_BYTES,
            RetentionOverflow::RefuseWrites,
            ReplicationServe::Durable,
        )
    }
}
