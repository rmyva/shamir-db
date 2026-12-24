//! Per-repo durability policy (PR1 Chunk B + amendments B2/B3 — engine
//! layer).
//!
//! [`DurabilityPolicy`] is the value type every repo carries: which WAL
//! commit tier commits ack at, what a replication pull may serve
//! (`durability.replication_serve`, `durable` clamps to `R`,
//! `completed_reseed` serves the completed prefix), and (consumed
//! in PR2) how much WAL the repo may retain and what to do when the
//! retention cap is exceeded.
//!
//! The typed enums (`WalCommitTier`, `RetentionOverflow`,
//! `ReplicationServe`) are wire-facing and live in
//! `shamir_query_types::durability`; they are re-exported here so
//! engine-internal paths (and tests) keep a stable import site.
//!
//! [`resolve()`] folds a server-default policy plus an optional
//! `DurabilityOverride` into the effective policy, accepting
//! `completed_reseed` (PR8 chunk 1) and enforcing the retention-vs-
//! segment-size minimum.
//!
//! The replication-bound helper [`replication_bound()`] implements the I3
//! invariant: a replication pull may never serve a version outside `R`, the
//! WAL's contiguous recoverability prefix, because versions above `R` do
//! not survive a power loss while the follower's bookmark does. Serve bound
//! = `min(confirmed, W, R)`.

mod durability_metrics;
#[allow(clippy::module_inception)] // the policy type lives in the file of the same name
mod durability_policy;
pub(crate) mod replication_bound;

// Test-only seam: the facade's durability tests set these knobs.
#[cfg(any(test, feature = "test-util"))]
#[doc(hidden)]
pub use replication_bound::{BOUND_WAIT_MS_FOR_TEST, SKIP_S_CLAMP_FOR_TEST};
mod resolve;

pub use durability_metrics::{DurabilityMetrics, DurabilityMetricsSnapshot};
// The snapshot's `fsync` payload type: re-exported so positional readers
// through the facade chain (`shamir_db::engine::repo::durability_policy`)
// can name it.
pub use durability_policy::effective_wal_segment_bytes;
pub use shamir_metrics::{Histogram, HistogramSnapshot, LATENCY_NS_BOUNDS};
// Test-only seam (the facade's durability tests need it): also exported
// when the engine forwards its `test-util` feature.
#[cfg(all(feature = "fjall", any(test, feature = "test-util")))]
pub use durability_policy::RecoverabilityCoverage;
pub use durability_policy::{
    checkpoint_allocation_floor_for, install_empty_coverage, read_replication_page,
};
pub use durability_policy::{
    DurabilityPolicy, DEFAULT_CHANGELOG_RETENTION_MAX_AGE_SECS,
    DEFAULT_CHANGELOG_RETENTION_MAX_BYTES, DEFAULT_WAL_RETENTION_MAX_BYTES,
};
pub(crate) use replication_bound::replication_bound_observed;
pub use replication_bound::{replication_bound, REPLICATION_BOUND_WAIT};
pub use resolve::resolve;

#[cfg(test)]
mod tests;

// Amendments B2/B3: the typed enums moved to shamir-query-types
// (wire-facing); re-exported so existing engine paths keep their import
// site.
pub use shamir_query_types::{ReplicationServe, RetentionOverflow, WalCommitTier};
