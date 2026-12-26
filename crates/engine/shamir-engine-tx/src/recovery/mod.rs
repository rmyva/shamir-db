// `tx::recovery` — V2 WAL recovery + cold-start reconciliation (stage E1
// regroup). Declarations and re-exports only. The former `tx/recovery.rs`
// body lives in `v2.rs`.
pub mod clean_horizon;
pub mod cold_reconcile;
mod index_scope;
mod interner_delta;
mod staged_incarnations;
mod v2;

pub use index_scope::is_supported_posting_key;
pub(crate) use interner_delta::apply_interner_delta;
pub(crate) use staged_incarnations::StagedIncarnations;
pub use v2::recover_inflight_v2_strict;
#[cfg(all(debug_assertions, any(test, feature = "test-util")))]
pub use v2::FAIL_HISTORY_SEED_TX_ID;
pub use v2::{recover_inflight_v2, recover_inflight_v2_entries, replay_v2_entry, replay_v2_op};
