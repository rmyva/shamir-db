//! Batch query executor — `QueryRunner` and supporting free functions.
//!
//! Executes a BatchPlan stage by stage, passing results between
//! dependent queries via FilterContext::resolved_refs.

mod arms_read;
mod arms_write;
mod fk_isolation;
mod helpers;
mod nested;
mod runner;

// #2196: `retry_on_unique_violation` is `pub(in crate::query::batch)` in
// `fk_isolation` and is re-exported here at that same bounded visibility so
// the decision-table tests in the separate `batch::tests` folder compile
// legally.
#[cfg(test)]
pub(in crate::query::batch) use fk_isolation::{
    implicit_tx_isolation_for_fk_parent, require_footprint_if_fk_child, retry_on_unique_violation,
    FkParentOpKind,
};
pub(in crate::query::batch) use helpers::{
    build_resolved_refs, commit_error_transaction_info, plan_abort_fault, resolve_skip,
    skip_or_abort, skipped_query_result, write_error,
};
#[cfg(test)]
pub(crate) use helpers::{effective_max_iterations, ABSOLUTE_MAX_FOR_EACH_ITERATIONS};
#[cfg(test)]
pub(in crate::query::batch) use helpers::{plan_abort_reason, transactional_body_outcome_error};
pub use runner::QueryRunner;

#[cfg(test)]
pub(in crate::query::batch) use fk_isolation::UniqueRetryCause;
#[cfg(test)]
pub(crate) use fk_isolation::{
    FkRoleDecisionHook, SetAfterBeginHook, SetRetryWaitHook, TEST_SET_AFTER_BEGIN_HOOK,
    TEST_SET_RETRY_WAIT_HOOK,
};
// #2196 C3: test-only re-exports of the pure production classifier pieces so
// the counted-closure tests in `batch::tests` invoke the ACTUAL classifier
// (`set_target_index_ids` = the pre-error target-index-id derivation;
// `commit_unique_retry_cause` = the real parser + target-index-id predicate).
// Re-export only — no production behavior change.
#[cfg(test)]
pub(in crate::query::batch) use fk_isolation::{
    commit_unique_retry_cause, set_target_index_ids, stage_unique_retry_cause,
};
#[cfg(test)]
pub(crate) use fk_isolation::{
    TEST_CHILD_PRE_ROLE_DECISION_HOOK, TEST_PARENT_PRE_ROLE_DECISION_HOOK,
};
#[cfg(test)]
pub(in crate::query::batch) use runner::execute_single_impl;
