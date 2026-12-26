//! [`ExecutionDeadline`] — cooperative wall-clock budget for a single
//! `execute_batch` call (#666 follow-up redesign).
//!
//! The original #666 fix wrapped the whole `execute_batch_impl` future in
//! `tokio::time::timeout`, which PREEMPTIVELY dropped the execution future
//! wherever it happened to be suspended. That was unsafe on two counts:
//!
//! 1. **`commit_tx` is explicitly non-cancel-safe at the API boundary**
//!    (see its doc comment in `crates/engine/shamir-engine/src/tx/commit.rs`):
//!    dropping its future between a successful Phase-4 `wal.begin` and
//!    Phase 7 leaves the tx DURABLY COMMITTED (recovery replays the WAL
//!    entry on the next open) while the client is told
//!    `Err(ExecutionTimedOut)` — a genuine WAL/in-memory state divergence.
//! 2. **`TxContext` has no `Drop` impl that frees Level-3 pessimistic
//!    locks** — they live in the per-table `MvccStore` and are released
//!    only by the EXPLICIT `release_pessimistic_locks` call sites on the
//!    normal error/commit paths. Dropping the execution future mid-plan
//!    skipped `execute_transactional_impl`'s `Err`-arm cleanup entirely
//!    and leaked the locks permanently (wound-wait makes younger txs wait
//!    unboundedly on the dead holder — the DoS gate became a DoS vector).
//!
//! The redesign replaces preemptive cancellation with COOPERATIVE deadline
//! checkpoints: the deadline is computed once at the public
//! `execute_batch` entry and threaded through the same call chain
//! `depth`/`params` already travel. At existing safe boundaries — before
//! each stage-alias dispatch, before each `ForEach` iteration, at
//! nested-batch entry, and immediately BEFORE `commit_tx` — [`check`]
//! turns an expired budget into an ordinary
//! `Err(BatchError::ExecutionTimedOut)` that flows through the normal
//! return path. Pessimistic-lock release and RAII rollback therefore
//! happen via the EXISTING `Err`-arm machinery, and nothing is ever
//! externally cancelled: once `commit_tx` is entered it always runs to
//! completion, because the deadline is only ever consulted before it is
//! called — never raced against it.
//!
//! Deliberate non-goal: a SINGLE op that stalls forever inside one
//! `.await` (a pathological I/O hang) is not interrupted by checkpoints —
//! that is a different failure class (an I/O-layer liveness concern), and
//! preemptively cancelling it is exactly the unsafe behaviour this
//! redesign removes. The realistic `max_execution_time_secs` threat model
//! — many ops / many `ForEach` iterations accumulating wall-clock time —
//! is fully covered: the batch is stopped at the next unit-of-work
//! boundary and does no further work.
//!
//! # Stuck ops
//!
//! An op that never returns is reported, not cancelled, by the OS-thread
//! watchdog (`query/batch/control/op_watchdog.rs`). Keep it outside the async
//! call graph: wrapping the op future (`tokio::select!`, `tokio::spawn`)
//! overflowed the 2 MiB test thread stacks on Windows.
//!
//! [`check`]: ExecutionDeadline::check

use std::time::{Duration, Instant};

use crate::query::batch::BatchError;

/// A wall-clock deadline consulted at cooperative checkpoints during batch
/// execution. `Copy` so it threads through the mutually-recursive executor
/// call chain (`execute_batch_impl` / `execute_plan_tx_impl` /
/// `QueryRunner::run`) as plainly as `depth` does.
#[derive(Debug, Clone, Copy)]
pub struct ExecutionDeadline {
    inner: Option<DeadlineInner>,
}

#[derive(Debug, Clone, Copy)]
struct DeadlineInner {
    /// The instant past which every subsequent checkpoint fails.
    deadline: Instant,
    /// The client-supplied budget, echoed verbatim in the error. A raw `0`
    /// is ENFORCED as the minimum 1-second budget (see
    /// [`ExecutionDeadline::from_budget_secs`]) but still REPORTED as `0`,
    /// matching the original #666 error shape.
    budget_secs: u64,
}

impl ExecutionDeadline {
    /// No budget: every [`check`](Self::check) passes. Used by the
    /// interactive-tx path (`execute_in_open_tx` → `execute_plan_tx`),
    /// which #666 deliberately excluded from the single-call wall-clock
    /// budget — an interactive transaction spans multiple client
    /// round-trips, so no single call's duration corresponds to "the whole
    /// transaction's lifetime".
    pub fn unbounded() -> Self {
        Self { inner: None }
    }

    /// Start the clock for a single `execute_batch` call.
    ///
    /// A client-supplied `max_execution_time_secs: 0` is treated as the
    /// smallest valid budget (1 second), NOT as "no timeout" — interpreting
    /// `0` as unlimited would let a client opt out of the DoS gate
    /// entirely, defeating its purpose. (`.max(1)` carried over unchanged
    /// from the original #666 entry point.)
    ///
    /// A huge `budget_secs` (e.g. `u64::MAX` — the sentinel
    /// `QueryLimitsCap::UNLIMITED` uses, reachable when no operator cap
    /// clamps it, such as the embedded/napi `execute_batch` path) must NOT
    /// panic: `Instant`'s `Add<Duration>` panics on overflow, unlike
    /// `tokio::time::timeout`'s internal `checked_add` (which the code this
    /// replaces relied on implicitly). `checked_add` here falls back to
    /// [`unbounded`](Self::unbounded) on overflow — a budget too large to
    /// even represent as a deadline is, for every practical purpose,
    /// equivalent to no budget at all; it can never actually elapse.
    pub fn from_budget_secs(budget_secs: u64) -> Self {
        let effective = budget_secs.max(1);
        match Instant::now().checked_add(Duration::from_secs(effective)) {
            Some(deadline) => Self {
                inner: Some(DeadlineInner {
                    deadline,
                    budget_secs,
                }),
            },
            None => Self::unbounded(),
        }
    }

    /// Test-only duration budget without the request's one-second minimum.
    /// Zero expires immediately; fractional seconds are reported rounded down.
    /// Overflow has the same effectively-unbounded semantics as request budgets.
    #[cfg(test)]
    pub(crate) fn from_duration(duration: Duration) -> Self {
        match Instant::now().checked_add(duration) {
            Some(deadline) => Self {
                inner: Some(DeadlineInner {
                    deadline,
                    budget_secs: duration.as_secs(),
                }),
            },
            None => Self::unbounded(),
        }
    }

    /// Remaining budget at an explicitly sampled monotonic instant.
    pub(in crate::query::batch) fn remaining_at(&self, now: Instant) -> Option<Duration> {
        self.inner
            .map(|d| d.deadline.saturating_duration_since(now))
    }

    /// Cooperative checkpoint: `Err(BatchError::ExecutionTimedOut)` once
    /// the budget has elapsed, `Ok(())` otherwise (and always `Ok` for an
    /// [`unbounded`](Self::unbounded) deadline).
    ///
    /// The returned error is an ORDINARY executor error — callers `?` it
    /// through the normal return path, so it reaches
    /// `execute_transactional_impl`'s existing `Err` arm (which releases
    /// pessimistic locks and never calls `commit_tx`) exactly like any
    /// other op failure. No cancel-safety surface is involved.
    pub fn check(&self) -> Result<(), BatchError> {
        match &self.inner {
            Some(d) if self.expired(d) => Err(BatchError::ExecutionTimedOut {
                budget_secs: d.budget_secs,
            }),
            _ => Ok(()),
        }
    }

    /// The single expiry predicate: the wall-clock deadline, plus (test
    /// builds only) the task-local viewed-rows trigger — no duplicated
    /// error construction, one place reports `ExecutionTimedOut`.
    fn expired(&self, d: &DeadlineInner) -> bool {
        let wall_clock = Instant::now() >= d.deadline;
        #[cfg(test)]
        let viewed = VIEWED_ROWS_FOR_TEST
            .try_with(|viewed| viewed.load(std::sync::atomic::Ordering::Relaxed) > 0)
            .unwrap_or(false);
        #[cfg(not(test))]
        let viewed = false;
        wall_clock || viewed
    }
}

/// A single op taking longer than this is logged (#1019): the cooperative
/// deadline (see this module's doc, "Deliberate non-goal") cannot interrupt
/// a stall INSIDE one op's `.await` — it only notices the overrun at the
/// NEXT checkpoint, once the stalled op finally returns. That makes a
/// single-op stall indistinguishable, from the error alone, from "many
/// small ops accumulated past the budget" — this warning exists so a future
/// occurrence is diagnosable (which alias, how long) straight from the log
/// instead of only a wall-clock/budget mismatch in the error message.
const SLOW_OP_WARN_THRESHOLD: std::time::Duration = std::time::Duration::from_secs(1);

/// Log a warning if a single op's execution took longer than
/// [`SLOW_OP_WARN_THRESHOLD`]. See its doc comment for why this exists.
pub(in crate::query::batch) fn warn_if_op_slow(alias: &str, elapsed: std::time::Duration) {
    if elapsed > SLOW_OP_WARN_THRESHOLD {
        log::warn!("batch op '{alias}' took {elapsed:?} to execute (exceeds the {SLOW_OP_WARN_THRESHOLD:?} slow-op logging threshold)");
    }
}

// Test-only task-local counter of rows the production row meter examined,
// scoped only around the `execute_batch` future a mid-collection timeout
// test drives. Other tasks see no scope, so `try_with` fails there and
// expiry stays wall-clock-only.
#[cfg(test)]
tokio::task_local! {
    static VIEWED_ROWS_FOR_TEST: std::sync::Arc<std::sync::atomic::AtomicU64>;
}

/// Test-only: run `fut` with a fresh viewed-rows counter in scope, and
/// hand the counter back so the test can assert how far execution read.
#[cfg(test)]
pub(in crate::query::batch) async fn with_viewed_rows_scope_for_test<F>(
    fut: F,
) -> (F::Output, std::sync::Arc<std::sync::atomic::AtomicU64>)
where
    F: std::future::Future,
{
    let counter = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let out = VIEWED_ROWS_FOR_TEST
        .scope(std::sync::Arc::clone(&counter), fut)
        .await;
    (out, counter)
}

/// Test-only: the production row meter reports `rows` examined rows. Outside
/// a test scope this is a no-op.
#[cfg(test)]
pub(crate) fn note_viewed_row_for_test(rows: u64) {
    let _ = VIEWED_ROWS_FOR_TEST.try_with(|viewed| {
        viewed.fetch_add(rows, std::sync::atomic::Ordering::Relaxed);
    });
}

/// Test-only: whether the current task runs inside a viewed-rows scope, so
/// the row meter must be created even without metrics or a byte budget.
#[cfg(test)]
pub(crate) fn viewed_row_scope_active_for_test() -> bool {
    VIEWED_ROWS_FOR_TEST.try_with(|_| true).unwrap_or(false)
}
