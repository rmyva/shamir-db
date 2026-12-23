//! Reopen configurations for the SCALE-ENVELOPE-1M bench: a FRESH
//! independently loaded fixture per configuration, the configuration's DDL
//! build(s) (fixture discarded after any FAILED one; `no_stall_sample`
//! keeps it valid), then the reopen phase.
//!
//! The reopen phase's ONE absolute deadline covers EVERY await below: the
//! pre-shutdown cardinality sample (`count_before`), the journal-writer
//! termination via BOTH public seams — `RepoInstance::shutdown_clean`
//! (remaining budget) AND `RepoInstance::seed_stop_journal_writer`, awaited
//! before drop — the drop/reopen, the real table read, the count, and the
//! index2 registry verification. `count_after` must equal `count_before`,
//! `count_after` must be > 0, and the real read must be non-empty (the load
//! target is nonzero). A shutdown failure/timeout means no reuse.

use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::{Duration, Instant as StdInstant};

use shamir_engine::repo::RepoInstance;
use tokio::time::timeout_at;
// Deadlines use Tokio's `Instant` (required by `timeout_at`); StdInstant = std.
use tokio::time::Instant;

use super::build::{build_family, expect_ready, index_name, BuildOutcome};
use super::fixture::{current_rows, load_fixture, readiness_read, Fixture};
use super::model::TABLE;
use super::model::{phase_bound, skipped_line, PhaseRecord, Run};
use super::writer::WriterPace;

/// One reopen configuration end-to-end. Failures never poison the other
/// configurations; a vector cutoff skips only the vector expectations.
pub async fn reopen_config(
    run: &mut Run,
    cfg: &str,
    families: &[&str],
    rows: u64,
    pace: WriterPace,
) {
    let Some(fixture) = load_fixture(run, &format!("load:{cfg}"), rows).await else {
        for f in families {
            skipped_line(run, "create_index", &format!("{cfg}:{f}"), "load_failed", 0);
        }
        skipped_line(run, &format!("reopen:{cfg}"), "-", "load_failed", 0);
        return;
    };
    let id_seq = Arc::new(AtomicU64::new(1_000_000_000));
    let mut expected: Vec<&str> = Vec::new();
    let mut fixture_usable = true;
    let mut vector_skipped = false;
    for f in families {
        if !fixture_usable {
            skipped_line(
                run,
                "create_index",
                &format!("{cfg}:{f}"),
                "prior_ddl_failed",
                0,
            );
            continue;
        }
        // The vector cutoff is decided INSIDE build_family — no precheck.
        // `no_stall_sample` is a failed measurement but a successful build:
        // the DDL completed and the writer had no errors, so the fixture
        // stays valid and the family keeps its reopen expectation.
        let outcome = build_family(
            run,
            &fixture.repo,
            "create_index",
            &format!("{cfg}:{f}"),
            Some(f),
            Arc::clone(&id_seq),
            pace.clone(),
        )
        .await;
        match outcome {
            BuildOutcome::Ok | BuildOutcome::NoStallSample => expected.push(f),
            BuildOutcome::Skipped => vector_skipped = true,
            BuildOutcome::Failed => fixture_usable = false,
        }
    }
    if !fixture_usable {
        skipped_line(run, &format!("reopen:{cfg}"), "-", "prior_ddl_failed", 0);
        drop(fixture);
        return;
    }
    if vector_skipped && expected.is_empty() {
        // vector_only above the memory envelope: the restart measurement
        // itself is skipped (combined configs still reopen/verify the
        // non-vector families; the vector skip line was already printed by
        // build_family).
        skipped_line(
            run,
            &format!("reopen:{cfg}"),
            "-",
            "rows_above_vector_envelope",
            0,
        );
        drop(fixture);
        return;
    }
    // Reopen phase: shared driver (also used by indexed mode's
    // `reopen_indexed:<cfg>`); the ONE absolute deadline inside covers
    // EVERY await below.
    reopen_existing(run, &format!("reopen:{cfg}"), fixture, &expected).await;
}

/// The reopen phase driver, shared by the all-mode `reopen:<cfg>`
/// configurations and the indexed `reopen_indexed:<cfg>`: `phase` is the
/// full phase label used in the record AND the SCALE_ERROR/SCALE_NOTE
/// lines, `fixture` is an already-built fixture (fresh-loaded with the
/// configuration's DDLs applied), `expected` the family tokens whose index
/// must be present and usable after the reopen.
///
/// The ONE absolute deadline covers EVERY await below: the
/// pre-shutdown cardinality sample (`count_before`), the journal-writer
/// termination via BOTH public seams — `RepoInstance::shutdown_clean`
/// (remaining budget) AND `RepoInstance::seed_stop_journal_writer`, awaited
/// before drop — the drop/reopen, the real table read, the count, and the
/// index verification. `count_after` must equal `count_before`,
/// `count_after` must be > 0, and the real read must be non-empty. A
/// shutdown failure/timeout means no reuse.
pub async fn reopen_existing(run: &mut Run, phase: &str, fixture: Fixture, expected: &[&str]) {
    let deadline = Instant::now() + super::model::phase_bound();
    let _ = shamir_bench_utils::peak_mem::reset();
    let started = StdInstant::now();
    let Fixture { _dir, repo } = fixture;
    let path = _dir.path().to_path_buf();
    let reopened = timeout_at(deadline, async {
        // Cardinality at reopen start (`count_before`); a fetch failure
        // FAILS the phase, no default.
        let mgr0 = repo.get_table(TABLE).await.map_err(|e| {
            println!("SCALE_ERROR phase={phase} error=get_table {e}");
            "get_table_failed"
        })?;
        let count_before = current_rows(&mgr0).await.map_err(|e| {
            println!("SCALE_ERROR phase={phase} error={e}");
            "cardinality_read_failed"
        })?;
        // The direct inserts only bump the in-memory counter: persist it so
        // the count after reopen is comparable (the seed path does the same).
        mgr0.counter().persist().await.map_err(|e| {
            println!("SCALE_ERROR phase={phase} error=counter_persist {e}");
            "counter_persist_failed"
        })?;
        drop(mgr0);
        // Await journal-writer termination via BOTH public seams, budgeted
        // by the SAME absolute deadline. `shutdown_clean` alone does not
        // await the journal writer; `seed_stop_journal_writer` does.
        let budget = deadline.saturating_duration_since(Instant::now());
        if let Err(e) = repo.shutdown_clean(budget).await {
            println!("SCALE_ERROR phase={phase} error=shutdown_clean {e}");
            return Err("shutdown_clean_failed");
        }
        if let Err(e) = repo.seed_stop_journal_writer().await {
            println!("SCALE_ERROR phase={phase} error=seed_stop_journal_writer {e}");
            return Err("journal_writer_stop_failed");
        }
        drop(repo);
        let repo = super::fixture::open(path).await.map_err(|e| {
            println!("SCALE_ERROR phase={phase} error={e}");
            "reopen_failed"
        })?;
        // Readiness proof: a REAL table read AND a count.
        let mgr = repo.get_table(TABLE).await.map_err(|e| {
            println!("SCALE_ERROR phase={phase} error=get_table {e}");
            "get_table_failed"
        })?;
        let read_count = readiness_read(&mgr).await.map_err(|e| {
            println!("SCALE_ERROR phase={phase} error={e}");
            "read_failed"
        })?;
        let count_after = current_rows(&mgr).await.map_err(|e| {
            println!("SCALE_ERROR phase={phase} error={e}");
            "count_read_failed"
        })?;
        if count_after != count_before {
            println!(
                "SCALE_ERROR phase={phase} error=count_mismatch \
                 count_before={count_before} count_after={count_after}"
            );
            return Err("count_mismatch");
        }
        if count_after == 0 {
            println!(
                "SCALE_ERROR phase={phase} error=empty_after_reopen \
                 count_before={count_before}"
            );
            return Err("empty_after_reopen");
        }
        if read_count == 0 {
            println!(
                "SCALE_ERROR phase={phase} error=empty_read_on_nonempty_table \
                 count={count_after}"
            );
            return Err("empty_read");
        }
        // Verify every expected index of THIS configuration is present,
        // `Ready`, not degraded `Failed`. Index2 families go through the
        // index2 registry; classic (regular/unique/sorted) indexes have
        // their own dedicated public existence checks (they never enter
        // the index2 registry).
        let descs = mgr.index2_registry().all_descriptors().await;
        for f in expected {
            let present = match *f {
                "regular" => mgr.index_exists("by_city").await,
                "unique" => mgr.unique_index_exists("by_id").await,
                "sorted" => mgr.sorted_index_exists("by_qty_sorted").await,
                _ => descs.iter().any(|d| expect_ready(d, f)),
            };
            if !present {
                let name_present = descs.iter().any(|d| d.name == index_name(f));
                println!(
                    "SCALE_ERROR phase={phase} error=index_not_ready \
                     family={f} name_present={name_present}"
                );
                return Err("index_not_ready");
            }
        }
        println!(
            "SCALE_NOTE phase={phase} note=ready count={count_after} \
             read_records={read_count}"
        );
        Ok((repo, count_before))
    })
    .await;
    let reopened = match reopened {
        Ok(p) => p,
        Err(_) => Err("reopen_timeout"),
    };
    let elapsed = started.elapsed();
    let (status, reason, reopen_rows) = match reopened {
        Ok((repo, count)) => {
            drop(repo);
            drop(_dir);
            ("ok", "-", count)
        }
        Err(e) => (
            if e == "reopen_timeout" {
                "timeout"
            } else {
                "error"
            },
            e,
            0,
        ),
    };
    run.record(PhaseRecord {
        phase,
        family: "-",
        status,
        rows: reopen_rows,
        writer_rows: 0,
        writer_total_rows: 0,
        elapsed,
        rows_per_sec: 0.0,
        stall_max_ms: 0.0,
        reason,
    });
}

/// Snapshot of the drain-progress observable state, read via PUBLIC seams
/// only: `TableManager::mvcc_store().overlay_len()` plus the repo tx gate's
/// `durable_watermark()`/`last_committed()`.
#[derive(Debug, Clone, Copy)]
pub struct DrainState {
    pub overlay_len: usize,
    pub durable_watermark: u64,
    pub last_committed: u64,
}

impl DrainState {
    /// The drain-complete criterion: an empty MVCC overlay OR the durable
    /// watermark having caught up with the last committed version. The
    /// `drain_all` return value is NEVER the oracle (it may be Ok(0) with a
    /// pending tail).
    fn complete(&self) -> bool {
        self.overlay_len == 0 || self.durable_watermark == self.last_committed
    }
}

/// Print the drain-progress note
/// `SCALE_NOTE note=overlay_len phase=<p> overlay_len=<m> durable_watermark=<d> last_committed=<v> stage=<s>`.
fn drain_state_note(phase: &str, s: &DrainState, stage: &str) {
    println!(
        "SCALE_NOTE note=overlay_len phase={phase} overlay_len={} \
         durable_watermark={} last_committed={} stage={stage}",
        s.overlay_len, s.durable_watermark, s.last_committed
    );
}

/// Observe the drain state via PUBLIC seams only. `None` (with a
/// `SCALE_ERROR`) iff a seam is inaccessible — that is a FAILED phase for
/// the caller. Suitable as the post-drain scan opportunity for `main.rs`.
/// Never wraps `drain_all`; the reads are plain state probes.
pub async fn observe_drain_state(repo: &RepoInstance) -> Option<DrainState> {
    let mgr = match repo.get_table(TABLE).await {
        Ok(m) => m,
        Err(e) => {
            println!("SCALE_ERROR error=observe_drain_state get_table {e}");
            return None;
        }
    };
    let Some(mvcc) = mgr.mvcc_store() else {
        println!("SCALE_ERROR error=observe_drain_state mvcc_store_unavailable");
        return None;
    };
    let gate = match repo.tx_gate().await {
        Ok(g) => g,
        Err(e) => {
            println!("SCALE_ERROR error=observe_drain_state tx_gate {e}");
            return None;
        }
    };
    Some(DrainState {
        overlay_len: mvcc.overlay_len(),
        durable_watermark: gate.durable_watermark(),
        last_committed: gate.last_committed(),
    })
}

/// Internal public bench result of a SUCCESSFUL drain phase: the exact
/// phase elapsed ms and the drain phase's OWN overlay measurements — the
/// exact pre-drain overlay length (observed before `quiesce_commits`,
/// never inferred from the hot scan) and the FINAL post-drain overlay
/// length after the last `drain_all` call.
#[derive(Debug, Clone, Copy)]
pub struct DrainScalingOutcome {
    pub elapsed_ms: f64,
    pub pre_overlay_len: usize,
    pub post_overlay_len: usize,
}

/// Safety cap on whole `drain_all` calls per phase (each call may replay a
/// large batch; the loop re-checks state BETWEEN calls only).
const DRAIN_MAX_CALLS: usize = 1_000;

/// Scaling drain phase (`scaling_drain:<n>@batch` / `@batch_tx`, caller
/// supplies the exact phase label): the public seed route's bounded portion
/// — `quiesce_commits` (30 s), the public
/// `repo.drainer().drain_all(repo.core())` replay, and `flush_all_history`.
///
/// NO cancellable `timeout_at`/`timeout` wraps `drain_all`: dropping it
/// mid-replay is unsafe. Instead the phase uses an iteration cap and ONE
/// total wall bound captured ONCE at phase start (the pre-state observation,
/// quiesce, every `drain_all` call, every post-call state observation and
/// the final flush are all part of the phase wall bound), checked AFTER each
/// COMPLETE non-cancellable operation/call — never cancelling or dropping a
/// started `drain_all`; an over-bound call that eventually completes is
/// still reported as `status=timeout reason=drain_incomplete` with the final
/// measured overlay/durable/committed numbers.
///
/// Completion is judged from MEASURED state after each call
/// (`observe_drain_state`): `overlay_len == 0` OR
/// `durable_watermark == last_committed` — never from the `drain_all`
/// return value (it can be Ok(0) despite a pending tail). Prints
/// `SCALE_NOTE note=overlay_len ... stage=pre_drain` / `stage=post_drain`
/// around the loop and `SCALE_NOTE note=drain ... drained=<k>` on success.
/// On bound/cap expiry: `status=timeout reason=drain_incomplete` with the
/// final overlay/durable/committed numbers in a `SCALE_ERROR` line and the
/// exact `drain_incomplete` PhaseRecord reason. On success returns a
/// [`DrainScalingOutcome`] with the exact phase ms and the drain's OWN
/// pre-drain and final post-drain overlay lengths; a failing/timeout record
/// is emitted on any failure (fixture never reused).
pub async fn drain_scaling(
    run: &mut Run,
    phase: &str,
    repo: &RepoInstance,
) -> Option<DrainScalingOutcome> {
    let _ = shamir_bench_utils::peak_mem::reset();
    let started = StdInstant::now();
    // ONE total wall bound captured ONCE at phase start; every await below
    // (pre-state observation, quiesce, drain_all calls, state observations,
    // final flush) is inside the phase wall bound, checked after each
    // COMPLETE non-cancellable operation.
    let deadline = Instant::now() + phase_bound();
    let expired = || Instant::now() >= deadline;
    let ms = || started.elapsed().as_secs_f64() * 1e3;
    let record_err = |run: &mut Run, reason: &str| {
        run.record(PhaseRecord {
            phase,
            family: "-",
            status: "error",
            rows: 0,
            writer_rows: 0,
            writer_total_rows: 0,
            elapsed: started.elapsed(),
            rows_per_sec: 0.0,
            stall_max_ms: 0.0,
            reason,
        });
    };
    // Pre-drain state note (part of the phase wall bound).
    let Some(pre) = observe_drain_state(repo).await else {
        record_err(run, "drain_state_unavailable");
        return None;
    };
    drain_state_note(phase, &pre, "pre_drain");
    if expired() {
        println!(
            "SCALE_ERROR phase={phase} reason=drain_incomplete bound_expired_after=pre_state \
             overlay_len={} durable_watermark={} last_committed={}",
            pre.overlay_len, pre.durable_watermark, pre.last_committed
        );
        run.record(PhaseRecord {
            phase,
            family: "-",
            status: "timeout",
            rows: 0,
            writer_rows: 0,
            writer_total_rows: 0,
            elapsed: started.elapsed(),
            rows_per_sec: 0.0,
            stall_max_ms: 0.0,
            reason: "drain_incomplete",
        });
        return None;
    }
    if let Err(e) = repo.quiesce_commits(Duration::from_secs(30)).await {
        // A quiesce error that returns BEFORE the deadline is a real failure;
        // one that returns AFTER the deadline falls through to the strict
        // timeout report below (the stage was never cancelled).
        if !expired() {
            println!("SCALE_ERROR phase={phase} error=quiesce_commits {e}");
            record_err(run, "drain_failed");
            return None;
        }
    }
    // Quiesce completed (possibly after the wall bound, success or error):
    // report timeout with the final measured numbers — the drain is never
    // cancelled.
    if expired() {
        // Report the final measured numbers after expiry, not the stale
        // pre-drain snapshot; if observation fails, the numbers are reported
        // as unavailable.
        match observe_drain_state(repo).await {
            Some(final_state) => {
                println!(
                    "SCALE_ERROR phase={phase} reason=drain_incomplete bound_expired_after=quiesce \
                     overlay_len={} durable_watermark={} last_committed={}",
                    final_state.overlay_len, final_state.durable_watermark, final_state.last_committed
                );
                drain_state_note(phase, &final_state, "final_timeout");
            }
            None => {
                println!(
                    "SCALE_ERROR phase={phase} reason=drain_incomplete bound_expired_after=quiesce \
                     overlay_len=unavailable durable_watermark=unavailable last_committed=unavailable"
                );
            }
        }
        run.record(PhaseRecord {
            phase,
            family: "-",
            status: "timeout",
            rows: 0,
            writer_rows: 0,
            writer_total_rows: 0,
            elapsed: started.elapsed(),
            rows_per_sec: 0.0,
            stall_max_ms: 0.0,
            reason: "drain_incomplete",
        });
        return None;
    }
    let mut drained_total: u64 = 0;
    let mut last_state = pre;
    let mut incomplete = false;
    for _ in 0..DRAIN_MAX_CALLS {
        // Whole-call loop: the previous drain_all is complete before any
        // bound check; never cancelled mid-replay.
        let n = match repo.drainer().drain_all(repo.core()).await {
            Ok(n) => n,
            Err(e) => {
                // A drain_all error that returns BEFORE the deadline is a
                // real failure; one that returns AFTER the deadline is a
                // strict timeout (the call was never cancelled).
                if !expired() {
                    println!("SCALE_ERROR phase={phase} error=drain_all {e}");
                    record_err(run, "drain_failed");
                    return None;
                }
                incomplete = true;
                break;
            }
        };
        // `drain_all` replays at most u64-sized row counts in practice; a
        // usize that does NOT fit u64 is a drain failure (no panic, no
        // silent truncation).
        let n = match u64::try_from(n) {
            Ok(n) => n,
            Err(e) => {
                println!("SCALE_ERROR phase={phase} error=drain_all count {e}");
                record_err(run, "drain_failed");
                return None;
            }
        };
        drained_total = drained_total.saturating_add(n);
        let Some(state) = observe_drain_state(repo).await else {
            // A state-read failure that returns BEFORE the deadline is
            // `state_unavailable`; after the deadline it is a strict timeout
            // with unavailable numbers (reported below).
            if !expired() {
                record_err(run, "drain_state_unavailable");
                return None;
            }
            incomplete = true;
            break;
        };
        drain_state_note(phase, &state, "post_drain");
        last_state = state;
        // Bound checked AFTER each complete non-cancellable call and its
        // state observation: the deadline is strict, so expiry wins EVEN
        // over measured completion (`state.complete()`); the overshoot is
        // observed and reported as a timeout below. `drain_all` is never
        // cancelled mid-replay.
        if expired() {
            incomplete = true;
            break;
        }
        // Completion from measured state, not the drain_all return value.
        if state.complete() {
            break;
        }
    }
    if !incomplete && !last_state.complete() {
        incomplete = true;
    }
    if incomplete {
        // Final measured state for the timeout report: one extra
        // observation after the last await (never cancels any call), so the
        // numbers are not the stale pre-drain snapshot. If that observation
        // fails, the numbers are reported as unavailable.
        match observe_drain_state(repo).await {
            Some(state) => {
                drain_state_note(phase, &state, "final_timeout");
                last_state = state;
                println!(
                    "SCALE_ERROR phase={phase} reason=drain_incomplete \
                     overlay_len={} durable_watermark={} last_committed={}",
                    last_state.overlay_len, last_state.durable_watermark, last_state.last_committed
                );
            }
            None => {
                println!(
                    "SCALE_ERROR phase={phase} reason=drain_incomplete \
                     overlay_len=unavailable durable_watermark=unavailable last_committed=unavailable"
                );
            }
        }
        run.record(PhaseRecord {
            phase,
            family: "-",
            status: "timeout",
            rows: drained_total,
            writer_rows: 0,
            writer_total_rows: 0,
            elapsed: started.elapsed(),
            rows_per_sec: 0.0,
            stall_max_ms: 0.0,
            reason: "drain_incomplete",
        });
        return None;
    }
    let flush_result = repo.flush_all_history().await;
    // The final flush is part of the phase wall bound: if it completed after
    // the bound expired — successfully OR with an error — the phase is a
    // strict timeout with the final measured numbers (the flush itself is
    // never cancelled).
    if expired() {
        // The flush is never cancelled, but the reported numbers must be
        // freshly observed AFTER the flush, not `last_state` from before
        // it; if observation fails, the numbers are reported as
        // unavailable. The final observation may extend past the deadline —
        // acceptable, as it is never cancelled.
        match observe_drain_state(repo).await {
            Some(final_state) => {
                println!(
                    "SCALE_ERROR phase={phase} reason=drain_incomplete \
                     bound_expired_after=flush_all_history \
                     overlay_len={} durable_watermark={} last_committed={}",
                    final_state.overlay_len,
                    final_state.durable_watermark,
                    final_state.last_committed
                );
                drain_state_note(phase, &final_state, "final_timeout");
            }
            None => {
                println!(
                    "SCALE_ERROR phase={phase} reason=drain_incomplete \
                     bound_expired_after=flush_all_history \
                     overlay_len=unavailable durable_watermark=unavailable last_committed=unavailable"
                );
            }
        }
        run.record(PhaseRecord {
            phase,
            family: "-",
            status: "timeout",
            rows: drained_total,
            writer_rows: 0,
            writer_total_rows: 0,
            elapsed: started.elapsed(),
            rows_per_sec: 0.0,
            stall_max_ms: 0.0,
            reason: "drain_incomplete",
        });
        return None;
    }
    if let Err(e) = flush_result {
        println!("SCALE_ERROR phase={phase} error=flush_all_history {e}");
        record_err(run, "drain_failed");
        return None;
    }
    println!("SCALE_NOTE note=drain phase={phase} drained={drained_total}");
    run.record(PhaseRecord {
        phase,
        family: "-",
        status: "ok",
        rows: drained_total,
        writer_rows: 0,
        writer_total_rows: 0,
        elapsed: started.elapsed(),
        rows_per_sec: 0.0,
        stall_max_ms: 0.0,
        reason: "-",
    });
    Some(DrainScalingOutcome {
        elapsed_ms: ms(),
        pre_overlay_len: pre.overlay_len,
        post_overlay_len: last_state.overlay_len,
    })
}
