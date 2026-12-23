//! Indexed mode (`SHAMIR_SCALE_ENVELOPE_MODE=indexed`): for each
//! configuration, in order — `regular`, `unique`, `sorted`, `fts`,
//! `functional`, `vector`, `all_families` (all six together) — a FRESH
//! fixture gets its configured indexes built on the EMPTY table
//! (`create_index_empty:<cfg>`: no concurrent writer, no stall window, DDL
//! time only; the fixture open and every DDL share ONE absolute phase
//! deadline), then N rows are loaded into the SAME indexed fixture through
//! the shared loader (`load_indexed:<cfg>`, route-tagged `@batch`/`@batch_tx`
//! when `SHAMIR_SCALE_ENVELOPE_LOADER` selects a batch route), then the existing robust
//! reopen logic runs (`reopen_indexed:<cfg>`). Indexes exist BEFORE the
//! load: this is the operator's "create indexes first" maintenance
//! measurement.
//!
//! Dependency rule: a failed or timed-out phase discards the fixture and
//! the dependent phases of THAT configuration emit
//! `skipped reason=prior_phase_failed`; every other configuration
//! still executes independently on its own fresh fixture.
//!
//! The vector cutoff (rows above the 4M-row memory envelope) is decided
//! BEFORE any DDL from the target N (the table is empty at decision time):
//! the `vector` configuration emits create/load/reopen skipped lines;
//! `all_families` skips ONLY the vector family's create line and its reopen
//! expectation — the other five families still create/load/reopen and the
//! vector skip line is still emitted.
//!
//! This module also hosts the scaling mode's same-table index-BEFORE-bulk-
//! load scenario (`scaling_index_before_create/_load/_reopen:<n>`), which
//! reuses the SAME empty-first-DDL + load-into-indexed-fixture machinery
//! per row count on its own fresh fixture (`scaling_index_before`), and the
//! DEDICATED index-order PAIR at the STEP-1 row count
//! `SHAMIR_SCALE_ENVELOPE_ROWS` (default 1,000,000) —
//! `scaling_env_after_load/_create/_reopen:<rows>@sfx` vs
//! `scaling_env_before_create/_load/_reopen:<rows>@sfx` (`scaling_env_pair`).
//! The pair is independent of the sweep list
//! (`SHAMIR_SCALE_ENVELOPE_SCALING_ROWS`, default 50k–400k) and uses
//! EXACTLY the configured step-1 `rows` on BOTH sides (never a mismatched
//! N), on the same table/schema/loader as every other scaling scenario.

use tokio::time::Instant;

use super::build::build_index_empty;
use super::fixture::{create_fixture, load_indexed};
use super::model::{loader_suffix, phase_bound, rec_zero, skipped_line, Run, VECTOR_MAX_ROWS};
use super::reopen;

/// Configuration order of the indexed mode: family tokens per configuration.
const CONFIGS: &[(&str, &[&str])] = &[
    ("regular", &["regular"]),
    ("unique", &["unique"]),
    ("sorted", &["sorted"]),
    ("fts", &["fts"]),
    ("functional", &["functional"]),
    ("vector", &["vector"]),
    (
        "all_families",
        &["regular", "unique", "sorted", "fts", "functional", "vector"],
    ),
];

/// One indexed configuration end-to-end on its own fresh fixture; failures
/// never poison the other configurations.
async fn indexed_config(run: &mut Run, cfg: &str, families: &[&str], rows: u64) {
    let empty_phase = format!("create_index_empty:{cfg}");
    // The load phase is ROUTE-TAGGED by the selected loader (`@batch` /
    // `@batch_tx`); the empty-first DDL and reopen phase names are unchanged.
    let load_phase = format!("load_indexed:{cfg}{}", loader_suffix());
    let reopen_phase = format!("reopen_indexed:{cfg}");
    // Vector cutoff from the CONFIGURED rows (the table is empty here).
    let cut = families.contains(&"vector") && rows > VECTOR_MAX_ROWS;

    // Phase 1: fresh fixture + the configuration's DDL(s) on the EMPTY
    // table, ALL under ONE absolute deadline.
    let deadline = Instant::now() + phase_bound();
    let _ = shamir_bench_utils::peak_mem::reset();
    let fixture = match create_fixture(&empty_phase, deadline).await {
        Ok(f) => f,
        Err((status, reason)) => {
            rec_zero(run, &empty_phase, "-", status, reason);
            skipped_line(run, &load_phase, "-", "prior_phase_failed", 0);
            skipped_line(run, &reopen_phase, "-", "prior_phase_failed", 0);
            return;
        }
    };
    let mut expected: Vec<&str> = Vec::new();
    let mut usable = true;
    for f in families {
        if cut && *f == "vector" {
            skipped_line(run, &empty_phase, f, "rows_above_vector_envelope", rows);
            continue;
        }
        if !usable {
            skipped_line(run, &empty_phase, f, "prior_phase_failed", 0);
            continue;
        }
        if build_index_empty(run, &fixture.repo, &empty_phase, f, 0, deadline)
            .await
            .is_some()
        {
            expected.push(f);
        } else {
            usable = false;
        }
    }
    if !usable {
        skipped_line(run, &load_phase, "-", "prior_phase_failed", 0);
        skipped_line(run, &reopen_phase, "-", "prior_phase_failed", 0);
        drop(fixture);
        return;
    }
    if cut && expected.is_empty() {
        // vector-only configuration above the envelope: all three phases
        // skip (the create skip line was already printed above).
        skipped_line(
            run,
            &load_phase,
            "vector",
            "rows_above_vector_envelope",
            rows,
        );
        skipped_line(
            run,
            &reopen_phase,
            "vector",
            "rows_above_vector_envelope",
            rows,
        );
        drop(fixture);
        return;
    }
    if cut {
        // all_families above the envelope: only the vector family skips its
        // reopen expectation; the other five still load and reopen.
        skipped_line(
            run,
            &reopen_phase,
            "vector",
            "rows_above_vector_envelope",
            rows,
        );
    }
    // Phase 2: load N rows into the SAME indexed fixture (shared loader;
    // rows/sec, allocator peak and RSS on the record; partial count on
    // timeout).
    if !load_indexed(run, &load_phase, &fixture, rows).await {
        skipped_line(run, &reopen_phase, "-", "prior_phase_failed", 0);
        drop(fixture);
        return;
    }
    // Phase 3: the existing reopen logic; every expected index must come
    // back Ready (classic families via their dedicated existence checks,
    // index2 families via the registry).
    reopen::reopen_existing(run, &reopen_phase, fixture, &expected).await;
}

/// The indexed mode: one fresh fixture per configuration, in order.
pub async fn run_indexed(run: &mut Run, rows: u64) {
    for (cfg, families) in CONFIGS {
        indexed_config(run, cfg, families, rows).await;
    }
}

/// The generic same-table index-BEFORE-bulk-load trio for ONE row count on
/// an INDEPENDENT fresh fixture: the REGULAR index is created on the EMPTY
/// table via the no-writer `build_index_empty` helper (separate index-build
/// time — genuinely an index BEFORE any row exists; open AND DDL share ONE
/// absolute phase deadline), then the SAME shared loader bulk-loads n rows
/// INTO the already-indexed fixture via the `load_indexed` helper (load
/// time; the index is maintained during the load — one outer wall timer
/// around the helper call, the phase record itself is unchanged), then
/// `reopen_scaling` closes and reopens the fixture (reopen time including
/// the index restore on open, count parity verified, AND the regular index
/// must be present/`Ready` after the reopen — `reopen_scaling` is called
/// with the expected token `regular`). Any failed phase emits the dependent
/// skip lines and abandons THIS fixture only; a fixture-creation failure is
/// recorded as the ACTUAL error/timeout via `rec_zero` (as indexed mode
/// does), never as an intentional skip, so a failed phase cannot exit 0.
/// `idx_create` is the summary index of the create point (`idx_create + 1`
/// load, `idx_create + 2` reopen); `prefix` is the family prefix
/// (`scaling_index_before` for the sweep variant, `scaling_env_before` for
/// the dedicated step-1-rows variant).
async fn index_before_trio(
    run: &mut Run,
    prefix: &str,
    n: u64,
    points: &mut [Vec<(u64, f64)>],
    idx_create: usize,
) {
    let sfx = loader_suffix();
    let create_phase = format!("{prefix}_create:{n}{sfx}");
    let load_phase = format!("{prefix}_load:{n}{sfx}");
    let reopen_phase = format!("{prefix}_reopen:{n}{sfx}");
    let deadline = Instant::now() + phase_bound();
    let _ = shamir_bench_utils::peak_mem::reset();
    let fixture = match create_fixture(&create_phase, deadline).await {
        Ok(f) => f,
        Err((status, reason)) => {
            rec_zero(run, &create_phase, "-", status, reason);
            skipped_line(run, &load_phase, "-", "prior_phase_failed", 0);
            skipped_line(run, &reopen_phase, "-", "prior_phase_failed", 0);
            return;
        }
    };
    let Some(create_ms) =
        build_index_empty(run, &fixture.repo, &create_phase, "regular", 0, deadline).await
    else {
        skipped_line(run, &load_phase, "-", "prior_phase_failed", 0);
        skipped_line(run, &reopen_phase, "-", "prior_phase_failed", 0);
        return;
    };
    points[idx_create].push((n, create_ms));
    let started = std::time::Instant::now();
    let loaded = load_indexed(run, &load_phase, &fixture, n).await;
    let load_ms = started.elapsed().as_secs_f64() * 1e3;
    if !loaded {
        skipped_line(run, &reopen_phase, "-", "prior_phase_failed", 0);
        return;
    }
    points[idx_create + 1].push((n, load_ms));
    let Some((_, reopen_ms)) =
        super::fixture::reopen_scaling(run, &reopen_phase, fixture, &["regular"]).await
    else {
        return;
    };
    points[idx_create + 2].push((n, reopen_ms));
}

/// The scaling-sweep index-BEFORE-bulk-load trio for ONE sweep row count n
/// (summary indices 11/12/13). Same loader/row shape/n as the sweep's
/// index-AFTER-load DDL phases.
pub(super) async fn scaling_index_before(run: &mut Run, n: u64, points: &mut [Vec<(u64, f64)>]) {
    index_before_trio(run, "scaling_index_before", n, points, 11).await;
}

/// The AFTER-load side of the DEDICATED index-order pair at the STEP-1 row
/// count `SHAMIR_SCALE_ENVELOPE_ROWS` (default 1,000,000) —
/// `scaling_env_after_load:<rows>@sfx` / `_create` / `_reopen` (summary
/// indices 16/17/18) on an INDEPENDENT fresh fixture: the fixture open is
/// UNTIMED and SEPARATE (actual error/timeout recorded via `rec_zero` on the
/// load phase, dependents skipped), then the shared loader loads EXACTLY
/// `rows` into the indexless fixture via the SAME `load_indexed` helper and
/// the SAME outer wall timer boundary as the BEFORE side (load time; the
/// load phase record itself is unchanged), then the REGULAR index is built
/// AFTER the load via `build_index_empty` (separate index-build time), then `reopen_scaling`
/// closes and reopens (reopen time; count parity; the regular index must be
/// present/`Ready` — expected token `regular`). Same table/schema/loader and
/// exactly the same N as the BEFORE side (`scaling_env_before`).
async fn scaling_env_after(run: &mut Run, rows: u64, points: &mut [Vec<(u64, f64)>]) {
    let sfx = loader_suffix();
    let load_phase = format!("scaling_env_after_load:{rows}{sfx}");
    let create_phase = format!("scaling_env_after_create:{rows}{sfx}");
    let reopen_phase = format!("scaling_env_after_reopen:{rows}{sfx}");
    let deadline = Instant::now() + phase_bound();
    let _ = shamir_bench_utils::peak_mem::reset();
    // Untimed, separate fixture open — the SAME boundary treatment as the
    // BEFORE side's `index_before_trio` (actual error/timeout via `rec_zero`).
    let fixture = match create_fixture(&load_phase, deadline).await {
        Ok(f) => f,
        Err((status, reason)) => {
            rec_zero(run, &load_phase, "-", status, reason);
            skipped_line(run, &create_phase, "-", "prior_phase_failed", 0);
            skipped_line(run, &reopen_phase, "-", "prior_phase_failed", 0);
            return;
        }
    };
    // SAME helper and timer boundary as the BEFORE side: one outer wall timer
    // around the `load_indexed` call.
    let started = std::time::Instant::now();
    let loaded = load_indexed(run, &load_phase, &fixture, rows).await;
    let load_ms = started.elapsed().as_secs_f64() * 1e3;
    if !loaded {
        skipped_line(run, &create_phase, "-", "prior_phase_failed", 0);
        skipped_line(run, &reopen_phase, "-", "prior_phase_failed", 0);
        drop(fixture);
        return;
    }
    points[16].push((rows, load_ms));
    let deadline = Instant::now() + phase_bound();
    let Some(create_ms) =
        build_index_empty(run, &fixture.repo, &create_phase, "regular", rows, deadline).await
    else {
        skipped_line(run, &reopen_phase, "-", "prior_phase_failed", 0);
        drop(fixture);
        return;
    };
    points[17].push((rows, create_ms));
    let Some((_, reopen_ms)) =
        super::fixture::reopen_scaling(run, &reopen_phase, fixture, &["regular"]).await
    else {
        return;
    };
    points[18].push((rows, reopen_ms));
}

/// The DEDICATED index-order PAIR at the STEP-1 row count
/// `SHAMIR_SCALE_ENVELOPE_ROWS` (default 1,000,000), independent of the
/// sweep list: the AFTER-load side (`scaling_env_after_*:<rows>@sfx`,
/// indices 16/17/18) and the BEFORE-load side (`scaling_env_before_*`,
/// indices 19/20/21, via the same `index_before_trio` machinery as the
/// sweep variant). BOTH sides use EXACTLY the configured `rows` — never a
/// mismatched N — on the same table/schema/loader, each on its own
/// INDEPENDENT fresh fixture, so one side's failure never skips the other.
pub(super) async fn scaling_env_pair(run: &mut Run, rows: u64, points: &mut [Vec<(u64, f64)>]) {
    scaling_env_after(run, rows, points).await;
    index_before_trio(run, "scaling_env_before", rows, points, 19).await;
}
