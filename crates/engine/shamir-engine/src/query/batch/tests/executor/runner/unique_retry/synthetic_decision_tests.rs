//! #2196 SYNTHETIC DECISION TABLE — these tests drive
//! `retry_on_unique_violation` directly with synthetic attempts (no repo, no
//! tx): they pin down the retry DECISION TABLE that the implicit INSERT
//! `on_conflict select` arm and the implicit upsert (`SetOp`) arm rely on —
//! the retry decision is made purely from the CAUSE attached to the attempt
//! failure (production causes: `TargetIndexMatch`, `StaleSnapshotTarget`, or
//! `None`): a stage-time `DuplicateKey` whose parsed index id matches the
//! op's PRE-ERROR target index ids is retried as `TargetIndexMatch` with NO
//! same-key/value proof, within the same bounded budget as the commit path;
//! a stale-snapshot owner result is retried as `StaleSnapshotTarget`; a
//! foreign-index violation (and any failure the classifiers cannot attribute
//! to one of the op's own target indexes — including a keyless stage-time
//! validation error or any non-unique commit error) classifies to `None` and
//! is NEVER retried — one attempt, error unchanged; once the budget is
//! exhausted the LAST error surfaces unchanged.
//!
//! NOTE: these are synthetic proofs of the retry budget/decision, NOT
//! end-to-end evidence; the real `execute_batch` race coverage lives in the
//! sibling `insert_race_tests` / `upsert_race_tests` /
//! `foreign_index_tests` modules, and the production-CLASSIFIER counted
//! closures in `classifier_cause_tests`.

use std::cell::Cell;
use std::rc::Rc;

use crate::query::batch::runner::query_runner::{retry_on_unique_violation, UniqueRetryCause};

use super::fixtures::{synth_failing_then_ok, synth_query_err};

/// A `UniqueViolation` on a DIFFERENT unique index (foreign index) is
/// classified by the production classifier to NO retry cause and is never
/// retried: one attempt, and the EXACT error surfaces unchanged.
#[tokio::test]
async fn synth_wrong_index_violation_is_not_retried() {
    let counter = Rc::new(Cell::new(0));
    let result = retry_on_unique_violation(synth_failing_then_ok(
        counter.clone(),
        99,
        synth_query_err("other-index"),
        None,
    ))
    .await;
    assert_eq!(
        result,
        Err(synth_query_err("other-index")),
        "the foreign violation must surface unchanged"
    );
    assert_eq!(counter.get(), 1, "no retry for another index's violation");
}

#[tokio::test]
async fn synth_stale_snapshot_target_is_retried() {
    let counter = Rc::new(Cell::new(0));
    let result = retry_on_unique_violation(synth_failing_then_ok(
        counter.clone(),
        1,
        synth_query_err("stale snapshot owner"),
        Some(UniqueRetryCause::StaleSnapshotTarget),
    ))
    .await;
    assert_eq!(result, Ok("committed"));
    assert_eq!(counter.get(), 2);
}

/// The explicit stage-time index-match cause (the violated unique index's
/// interned id is one of the op's PRE-ERROR target index ids) retries
/// WITHOUT any same-key/value proof: with `failures = 2` the first two
/// attempts fail and the third (full) attempt succeeds — three invocations
/// total, within budget.
#[tokio::test]
async fn synth_target_index_match_retries_within_budget() {
    let counter = Rc::new(Cell::new(0));
    let result = retry_on_unique_violation(synth_failing_then_ok(
        counter.clone(),
        2,
        synth_query_err("target-index-duplicate"),
        Some(UniqueRetryCause::TargetIndexMatch),
    ))
    .await;
    assert_eq!(
        result,
        Ok("committed"),
        "index-id match alone must drive the retry (no same-key proof)"
    );
    assert_eq!(counter.get(), 3, "two failing attempts, then third commits");
}

/// The index-match cause keeps its bounded budget: a persistent violation
/// still yields exactly 3 FULL attempts, then the LAST error surfaces
/// unchanged.
#[tokio::test]
async fn synth_target_index_match_budget_is_three_attempts() {
    let counter = Rc::new(Cell::new(0));
    let result = retry_on_unique_violation(synth_failing_then_ok(
        counter.clone(),
        usize::MAX,
        synth_query_err("persistent target-index duplicate"),
        Some(UniqueRetryCause::TargetIndexMatch),
    ))
    .await;
    assert_eq!(
        result,
        Err(synth_query_err("persistent target-index duplicate")),
        "exhaustion surfaces the last index-match violation exactly"
    );
    assert_eq!(counter.get(), 3, "at most 3 full attempts, never more");
}

/// Foreign-index NON-RETRY for the upsert MERGE leg, synthetic twin of the
/// end-to-end regression
/// `upsert_merge_foreign_index_duplicate_surfaces_unique_violation_unretried`
/// (which has no attempt hook in the real commit path): a violation whose
/// key belongs to a DIFFERENT unique index than the op's own target indexes
/// classifies to NO cause and must go through the retry helper EXACTLY ONCE,
/// error unchanged.
#[tokio::test]
async fn synth_upsert_merge_foreign_index_duplicate_attempts_once() {
    let counter = Rc::new(Cell::new(0));
    let result = retry_on_unique_violation(synth_failing_then_ok(
        counter.clone(),
        99,
        synth_query_err("foreign-index-merge"),
        None,
    ))
    .await;
    assert_eq!(
        result,
        Err(synth_query_err("foreign-index-merge")),
        "the foreign-index merge duplicate must surface unchanged"
    );
    assert_eq!(
        counter.get(),
        1,
        "foreign-index merge attempts exactly once"
    );
}

/// A failure with NO cause (stage-time validation, non-unique commit error,
/// cancellation) is never retried; the EXACT error surfaces unchanged.
#[tokio::test]
async fn synth_keyless_failure_is_not_retried() {
    let counter = Rc::new(Cell::new(0));
    let result = retry_on_unique_violation(synth_failing_then_ok(
        counter.clone(),
        99,
        synth_query_err("stage"),
        None,
    ))
    .await;
    assert_eq!(result, Err(synth_query_err("stage")));
    assert_eq!(counter.get(), 1);
}
