//! #2196 unique-retry suite submodule manifest — topic split of the former
//! single-file `unique_retry_tests.rs` (pure code move, every test name and
//! assertion retained):
//!
//! - `fixtures` — shared repo/batch builders, the barrier race driver, the
//!   strict/tolerant result assertions, and the synthetic attempt helpers.
//! - `synthetic_decision_tests` — the synthetic retry DECISION TABLE driven
//!   directly against `retry_on_unique_violation` (no repo, no tx).
//! - `classifier_cause_tests` — counted-closure attempt-count proofs whose
//!   classified cause comes from the ACTUAL production classifier
//!   (`set_target_index_ids` + `commit_unique_retry_cause`); classifier-level
//!   (NOT end-to-end) evidence.
//! - `insert_race_tests` — REAL same-key INSERT `on_conflict select` races.
//! - `upsert_race_tests` — REAL same-key upsert (`SetOp`) races, including
//!   the mixed INSERT/upsert race with per-op-kind result validation.
//! - `foreign_index_tests` — REAL foreign-index non-retry regressions and
//!   the explicit-tx `CommitError::UniqueViolation` scope contract.

pub mod classifier_cause_tests;
pub mod fixtures;
pub mod foreign_index_tests;
pub mod insert_race_tests;
pub mod synthetic_decision_tests;
pub mod upsert_race_tests;
