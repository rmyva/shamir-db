//! Facade shim: the tx layer is the crate `shamir-engine-tx`; every historical
//! `tx::*` path keeps resolving here with the audience it had. A module that
//! gained cross-crate items is re-exported item by item from its own file.

pub mod apply_replicated;
pub mod commit;
pub mod commit_phases;
pub mod drainer;
pub mod recovery;

pub use shamir_engine_tx::{
    apply_replicated_batch, commit_tx, recover_inflight_v2, release_interactive_tx_locks,
    replay_v2_entry, replay_v2_op, wal_ops_from_tx, ApplyOutcome, ApplyPolicy,
    BackgroundCommitHandle, ChangeOp, ChangelogEvent, CommitError, IsolationLevel, JournalRead,
    MaterializationState, RecordChange, ReplicatedEvent, RepoCore, RepoVersionProvider,
    SnapshotGuard, TxContext, TxId, TxLockGuard, TxOutcome,
};
pub use shamir_engine_tx::{predicate_range, replicated_event, tx_outcome};

#[cfg(test)]
pub(crate) use shamir_engine_tx::clean_horizon;
pub(crate) use shamir_engine_tx::{ack, cold_reconcile, drain, pre_commit};
pub(crate) use shamir_engine_tx::{CommitTailBarrier, TxHorizon};

// Internals reached by the facade's own suites (`tests` below).
#[cfg(test)]
pub(crate) use shamir_engine_tx::{materialize, publish_journaled, replication, test_seams};

// The tx suites that need `RepoInstance` live beside the crate they cover.
#[cfg(test)]
#[path = "../../../shamir-engine-tx/src/tests/mod.rs"]
pub(crate) mod tests;
