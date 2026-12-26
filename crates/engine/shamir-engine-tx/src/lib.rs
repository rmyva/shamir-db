//! The transaction layer: commit pipeline, drain, recovery and follower
//! apply. Re-exported by the `shamir-engine` facade at `shamir_engine::tx::*`.
//!
//! The suites under `tests/` that need `RepoInstance` are compiled by the
//! facade (`shamir-engine/src/tx/mod.rs`), which reaches this crate through
//! the `test-util` seams.

// The moved modules keep their historical crate-local paths.
extern crate self as tx;

pub(crate) use shamir_engine_repo as repo;
pub(crate) use shamir_engine_repo::meta;
pub(crate) use shamir_engine_table as table;
pub(crate) use shamir_index as index2;
pub(crate) use shamir_index::base_index as index;

#[cfg(any(test, feature = "test-util"))]
#[doc(hidden)]
#[path = "commit/test_seams.rs"]
pub mod test_seams;

pub mod commit;
pub mod drain;
pub mod preparation;
pub mod recovery;
pub mod replication;

pub use commit::acknowledgement as ack;
pub(crate) use commit::pipeline::phase::finalize;
pub use commit::pipeline::phase::materialize;
#[cfg(any(test, feature = "test-util"))]
#[doc(hidden)]
pub use commit::pipeline::phase::publish_journaled;
pub use drain::drainer;
pub use preparation::pre_commit;
pub use preparation::predicate_range;
pub use preparation::repo_version_provider::RepoVersionProvider;
pub use recovery::{clean_horizon, cold_reconcile};
pub use replication::follower_durability;
pub use replication::{apply_replicated, replicated_event};

pub use apply_replicated::{apply_replicated_batch, ApplyOutcome, ApplyPolicy};
/// The tx-layer aggregate of a repository's shared state: the public face
/// `query::batch` code resolves through `BatchResolver::resolve_repo` and
/// holds (cheap `Clone`) instead of the `RepoInstance` shell. Construction
/// stays with the shell (`RepoCore::from_shell`).
pub use commit::core::repo_core::RepoCore;
pub use commit::core::tx_horizon::TxHorizon;
pub(crate) use commit::pipeline::driver::commit_driver::CommitDriver;
pub use commit::pipeline::driver::commit_tail_barrier::CommitTailBarrier;
pub use commit::pipeline::driver::lock_release::TxLockGuard;
pub use commit::pipeline::driver::tx_outcome;
pub use commit::pipeline::phase::commit_phases;
pub use commit::release_interactive_tx_locks;
pub use commit::release_pessimistic_locks;
pub use commit::{commit_tx, wal_ops_from_tx, TxError as CommitError};
pub use recovery::{
    recover_inflight_v2, recover_inflight_v2_entries, replay_v2_entry, replay_v2_op,
};
pub use replicated_event::ReplicatedEvent;
pub use tx_outcome::{BackgroundCommitHandle, MaterializationState, TxOutcome};

// The `shamir-tx` overlay/handle types, so the `shamir-db` facade (which
// depends on the engine, not on `shamir-tx`) can name them in its
// interactive-tx methods: the SAME concrete types `shamir-server` names.
pub use shamir_tx::{IsolationLevel, SnapshotGuard, TxContext, TxId};

// The changefeed event types behind `subscribe_changelog` /
// `read_changelog_from`.
pub use shamir_tx::{ChangeOp, ChangelogEvent, JournalRead, RecordChange};
