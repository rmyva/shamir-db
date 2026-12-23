//! Shared configuration, phase-record model and machine-readable reporting
//! for the SCALE-ENVELOPE-1M bench. The crate-level rationale (why this is
//! not `bench_scale_tool::Harness`) lives in `main.rs`.

use std::time::Duration;

/// Table under measurement in every fixture.
pub const TABLE: &str = "scale_envelope";
pub const DEFAULT_ROWS: u64 = 1_000_000;
pub const DEFAULT_PHASE_SECS: u64 = 1800;
/// Writer pacing (env `SHAMIR_SCALE_ENVELOPE_WRITE_INTERVAL_MS`): sleep
/// between writer single-row inserts so a regular index phase cannot pile up
/// millions of writes / a multi-GB allocator peak. Default 8 ms.
pub const DEFAULT_WRITE_INTERVAL_MS: u64 = 8;
/// Successful writer rows allowed per DDL phase (env
/// `SHAMIR_SCALE_ENVELOPE_WRITER_MAX_ROWS`); after the cap the writer stops
/// issuing writes while the DDL continues. Default 2000.
pub const DEFAULT_WRITER_MAX_ROWS: u64 = 2_000;
/// Vector family: dim 64 is a compact but REALISTIC embedding width; the
/// 4M-row bound is a MEMORY envelope (~256 MiB of f32 payload plus the
/// HNSW graph at 1M rows). Above it the family is skipped with a printed
/// machine-readable reason, using the CURRENT table cardinality (sampled
/// after writer readiness).
pub const VECTOR_MAX_ROWS: u64 = 4_000_000;
pub const VECTOR_DIM: u32 = 64;

/// Scaling mode row counts (env `SHAMIR_SCALE_ENVELOPE_SCALING_ROWS`),
/// comma-separated strict u64 list, default below.
pub const DEFAULT_SCALING_ROWS: &[u64] = &[50_000, 100_000, 200_000, 400_000];

/// Loader selection (env `SHAMIR_SCALE_ENVELOPE_LOADER`, STRICT: absence or
/// `table` = the historical per-row `TableManager::insert` loader (names and
/// behavior unchanged); `batch` = builder-typed 1000-row inserts per chunk
/// through the PRODUCTION batch execute route (`DbRequest::Execute` →
/// `execute_with_rid` → `ShamirDb::execute_with_policy_and_repo_observer_and_cancel`
/// → `shamir_engine::query::batch::execute_batch` — `BatchRequest.transactional`
/// is false, but the single insert op's non-tx arm (`run_insert_arm`) opens an
/// IMPLICIT batch tx via `begin_implicit_batch_tx` (which explicitly picks
/// `IsolationLevel::Snapshot`) and commits once per insert op/chunk, so request
/// isolation is NOT request-level on a nontransactional batch. Fixture repo:
/// `BoxRepoFactory::fjall_raw` → `from_factory` (wal_dir `Some`) →
/// `DurabilityPolicy::default()` ⇒ `WalCommitTier::Buffered` (file-WAL ⇒
/// effective tier Buffered));
/// `batch_tx` = the SAME chunks, each 1000-row batch inside ONE interactive
/// transaction (`open_interactive_tx` → `execute_in_open_tx` →
/// `commit_interactive_tx`, ONE explicit Snapshot transaction per chunk —
/// under the server's `TxBegin/TxExecute/TxCommit` route; IS reachable via
/// public `shamir_engine::query::batch` re-exports plus the public
/// `RepoInstance::core()`, no private access or visibility change).
/// Any other value is a `SCALE_ERROR` and exits nonzero BEFORE any phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Loader {
    Table,
    Batch,
    BatchTx,
}

impl Loader {
    /// Name printed on the startup config note.
    pub fn name(self) -> &'static str {
        match self {
            Loader::Table => "table",
            Loader::Batch => "batch",
            Loader::BatchTx => "batch_tx",
        }
    }
}

/// Strict parse: only absence / `table` / `batch` / `batch_tx` accepted
/// (non-Unicode also fails; an empty or whitespace-only value selects
/// `Table`). The caller prints the `SCALE_ERROR` and exits
/// before the config note / any phase.
pub fn parse_loader() -> Result<Loader, String> {
    match std::env::var("SHAMIR_SCALE_ENVELOPE_LOADER") {
        Ok(ref v) if v.trim().is_empty() => Ok(Loader::Table),
        Ok(ref v) if v == "table" => Ok(Loader::Table),
        Ok(ref v) if v == "batch" => Ok(Loader::Batch),
        Ok(ref v) if v == "batch_tx" => Ok(Loader::BatchTx),
        Ok(other) => Err(format!(
            "error=invalid_loader value={other} accepted=table,batch,batch_tx \
             env=SHAMIR_SCALE_ENVELOPE_LOADER"
        )),
        Err(std::env::VarError::NotPresent) => Ok(Loader::Table),
        Err(_) => Err("error=invalid_loader value=<non_unicode> \
                       accepted=table,batch,batch_tx env=SHAMIR_SCALE_ENVELOPE_LOADER"
            .to_string()),
    }
}

static LOADER: std::sync::OnceLock<Loader> = std::sync::OnceLock::new();

/// Install the validated loader (called once from `run()` before any phase).
pub fn init_loader(l: Loader) {
    let _ = LOADER.set(l);
}

/// The installed loader (`Table` as a safe fallback if never installed).
pub fn loader() -> Loader {
    *LOADER.get().unwrap_or(&Loader::Table)
}

/// Route tag appended to loader-affected phase names: table keeps the
/// historical names (empty suffix); batch/batch_tx append `@batch` /
/// `@batch_tx` AFTER the row count (e.g. `scaling_load:50000@batch`).
pub fn loader_suffix() -> &'static str {
    match loader() {
        Loader::Table => "",
        Loader::Batch => "@batch",
        Loader::BatchTx => "@batch_tx",
    }
}

/// Rows per batch/transaction chunk of the batch loaders.
pub const BATCH_ROWS: u64 = 1_000;

/// Strict parse of `SHAMIR_SCALE_ENVELOPE_SCALING_ROWS`: comma-separated
/// positive u64 tokens; malformed, zero or empty-token lists are
/// errors (caller prints SCALE_ERROR and exits before any phase). Absence
/// or an empty / whitespace-only value defaults to `DEFAULT_SCALING_ROWS`.
pub fn parse_scaling_rows() -> Result<Vec<u64>, String> {
    let raw = match std::env::var("SHAMIR_SCALE_ENVELOPE_SCALING_ROWS") {
        Ok(v) => v,
        Err(std::env::VarError::NotPresent) => return Ok(DEFAULT_SCALING_ROWS.to_vec()),
        Err(_) => return Err("reason=non_unicode".to_string()),
    };
    if raw.trim().is_empty() {
        return Ok(DEFAULT_SCALING_ROWS.to_vec());
    }
    let mut out = Vec::new();
    for tok in raw.split(',') {
        if tok.trim().is_empty() {
            return Err(format!("reason=empty_token raw={raw}"));
        }
        let v: u64 = tok
            .trim()
            .parse()
            .map_err(|_| format!("reason=malformed raw={raw} token={tok}"))?;
        if v == 0 {
            return Err(format!("reason=zero raw={raw} token={tok}"));
        }
        out.push(v);
    }
    Ok(out)
}

pub fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

pub fn phase_bound() -> Duration {
    Duration::from_secs(env_u64(
        "SHAMIR_SCALE_ENVELOPE_PHASE_SECS",
        DEFAULT_PHASE_SECS,
    ))
}

/// Opt-in scaling-mode MVCC overlay GC (env
/// `SHAMIR_SCALE_ENVELOPE_SCALING_GC`): ONLY the exact value `1` enables it
/// (default OFF — the cold state comes from close+reopen instead).
pub fn scaling_gc_enabled() -> bool {
    std::env::var("SHAMIR_SCALE_ENVELOPE_SCALING_GC").as_deref() == Ok("1")
}

/// Scaling-mode GC row-count cutoff (env
/// `SHAMIR_SCALE_ENVELOPE_SCALING_GC_MAX_ROWS`): the opt-in GC fixture is
/// loaded and measured only at or below this many rows; above it the GC
/// phases are skipped with `reason=gc_above_max_rows`.
pub const DEFAULT_SCALING_GC_MAX_ROWS: u64 = 100_000;

pub fn scaling_gc_max_rows() -> u64 {
    env_u64(
        "SHAMIR_SCALE_ENVELOPE_SCALING_GC_MAX_ROWS",
        DEFAULT_SCALING_GC_MAX_ROWS,
    )
}

/// Linux process high-water RSS in KiB from `/proc/self/status` (`VmHWM`).
/// `None` (printed as `unavailable`) on non-Linux or unreadable status.
pub fn peak_rss_kib() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            let kib = rest.trim().strip_suffix(" kB")?.trim().parse().ok()?;
            return Some(kib);
        }
    }
    None
}

/// Fields of one machine-readable phase record. `writer_rows` is the number
/// of successful writes whose COMPLETION fell inside the DDL window (the
/// stall population); `writer_total_rows` is ALL successful writes of the
/// phase (warm-up, in-window, and any pre-cap writes of skipped phases).
pub struct PhaseRecord<'a> {
    pub phase: &'a str,
    pub family: &'a str,
    pub status: &'a str,
    pub rows: u64,
    pub writer_rows: u64,
    pub writer_total_rows: u64,
    pub elapsed: Duration,
    pub rows_per_sec: f64,
    pub stall_max_ms: f64,
    pub reason: &'a str,
}

/// Run-wide tracker. `record` CENTRALIZES failure marking: any status
/// except `ok`/intentional `skipped` fails the run (exit is nonzero). Note
/// `no_stall_sample` marks the run failed here — it IS a failed measurement —
/// while the build-level fixture-safety outcome is decided separately by
/// `build::BuildOutcome`.
pub struct Run {
    peak_max: usize,
    failed: bool,
}

impl Run {
    pub fn new() -> Self {
        Self {
            peak_max: 0,
            failed: false,
        }
    }
    pub fn record(&mut self, rec: PhaseRecord) {
        if rec.status != "ok" && rec.status != "skipped" {
            self.failed = true;
        }
        self.peak_max = self.peak_max.max(phase_line(rec));
    }
    pub fn failed(&self) -> bool {
        self.failed
    }
    pub fn peak_max(&self) -> usize {
        self.peak_max
    }
}

/// Print one phase line; returns its `peak_bytes` for the aggregate max.
fn phase_line(rec: PhaseRecord) -> usize {
    let peak = shamir_bench_utils::peak_mem::current_peak();
    let rss = match peak_rss_kib() {
        Some(kib) => kib.to_string(),
        None => "unavailable".to_string(),
    };
    println!(
        "SCALE_PHASE phase={p} family={fam} status={s} rows={rws} \
         writer_rows={wr} writer_total_rows={wtr} elapsed_ms={:.0} \
         rows_per_sec={rps:.1} stall_max_ms={sm:.1} peak_bytes={peak} \
         peak_rss_kib={rss} reason={reason}",
        rec.elapsed.as_secs_f64() * 1e3,
        p = rec.phase,
        fam = rec.family,
        s = rec.status,
        rws = rec.rows,
        wr = rec.writer_rows,
        wtr = rec.writer_total_rows,
        rps = rec.rows_per_sec,
        sm = rec.stall_max_ms,
        reason = rec.reason,
    );
    peak
}

/// Emit a dependent phase as skipped (machine-readable reason). `rows` is
/// the real starting cardinality when sampled (vector cutoff), else 0;
/// skips never fail the run — the failed root keeps the exit nonzero.
pub fn skipped_line(run: &mut Run, phase: &str, family: &str, reason: &str, rows: u64) {
    run.record(PhaseRecord {
        phase,
        family,
        status: "skipped",
        rows,
        writer_rows: 0,
        writer_total_rows: 0,
        elapsed: Duration::ZERO,
        rows_per_sec: 0.0,
        stall_max_ms: 0.0,
        reason,
    });
}

/// Zero-row error/timeout record: all fields, both memory metrics, centralized.
pub fn rec_zero(run: &mut Run, phase: &str, family: &str, status: &str, reason: &str) {
    run.record(PhaseRecord {
        phase,
        family,
        status,
        rows: 0,
        writer_rows: 0,
        writer_total_rows: 0,
        elapsed: Duration::ZERO,
        rows_per_sec: 0.0,
        stall_max_ms: 0.0,
        reason,
    });
}

/// Endpoint-only exponent fit over successful `n:ms` points: the exponent
/// `ln(t_last/t_first) / ln(n_last/n_first)` between the FIRST and LAST
/// point, two decimals; `unavailable` when fewer than two points, a
/// degenerate endpoint or a non-positive time. Used by the scaling
/// `SCALE_SUMMARY` lines (`main.rs`).
pub(super) fn fit_exponent(points: &[(u64, f64)]) -> String {
    if points.len() < 2 {
        return "unavailable".to_string();
    }
    let (n0, t0) = points[0];
    let (n1, t1) = points[points.len() - 1];
    if n1 == n0 || t0 <= 0.0 || t1 <= 0.0 {
        return "unavailable".to_string();
    }
    format!(
        "{:.2}",
        (t1.ln() - t0.ln()) / ((n1 as f64).ln() - (n0 as f64).ln())
    )
}

/// `n:m,...` token list of one overlay side per row count (`-` when empty).
pub(super) fn overlay_field(
    ns: &[u64],
    obs: &[OverlayObs],
    side: fn(&OverlayObs) -> Option<usize>,
) -> String {
    let mut s = String::new();
    for (n, o) in ns.iter().zip(obs.iter()) {
        if let Some(v) = side(o) {
            if !s.is_empty() {
                s.push(',');
            }
            s.push_str(&format!("{n}:{v}"));
        }
    }
    if s.is_empty() {
        "-".to_string()
    } else {
        s
    }
}

/// `n:pre/post,...` token list of the DRAIN family: per row count n, the
/// exact pre-drain and final post-drain overlay lengths measured BY the
/// drain phase (not inferred from the hot scan); `-` when empty.
pub(super) fn drain_overlay_field(ns: &[u64], obs: &[OverlayObs]) -> String {
    let mut s = String::new();
    for (n, o) in ns.iter().zip(obs.iter()) {
        if let (Some(pre), Some(post)) = (o.pre, o.drain_post) {
            if !s.is_empty() {
                s.push(',');
            }
            s.push_str(&format!("{n}:{pre}/{post}"));
        }
    }
    if s.is_empty() {
        "-".to_string()
    } else {
        s
    }
}

/// Execution order per row count: the SECOND reopen
/// (`scaling_reopen_snapshot`) happens AFTER the cold list scan — the
/// reopened instance first serves `scaling_scan_cold`, then is shut down
/// and reopened again for `scaling_scan_snapshot_cold`. `scaling_drain` +
/// `scaling_scan_post_drain` execute ONLY for the batch/batch_tx loaders;
/// the `table` loader preserves its historical phases/order exactly (those
/// two families never run, skip, or record points for it). The cold state
/// comes from CLOSE + REOPEN (`scaling_reopen`, the robust shared reopen
/// routine); `scaling_flush` + `scaling_gc_overlay` run on an INDEPENDENT
/// fresh fixture only when the opt-in
/// `SHAMIR_SCALE_ENVELOPE_SCALING_GC=1` is set (skipped per n otherwise).
/// Freshly REOPENED instance per cold scan: `scaling_reopen` produces the
/// instance the cold list scan runs on; that instance is then shut down and
/// reopened AGAIN (`scaling_reopen_snapshot`) so the cold snapshot scan
/// measures the first read after ITS OWN open, never a warmed one. The
/// index-BEFORE-load trio (`scaling_index_before_*`) runs on an INDEPENDENT
/// fresh fixture immediately before the opt-in GC pair (both AFTER the
/// after-load DDLs of the reopen fixture; both on their own independent
/// fixtures — index-before ALWAYS runs, even after a failed after-load
/// regular build). Finally the DEDICATED index-order PAIR
/// (`scaling_env_after_*` vs `scaling_env_before_*`) runs ONCE at the
/// STEP-1 row count `SHAMIR_SCALE_ENVELOPE_ROWS` (default 1,000,000) —
/// independent of the sweep list (`SHAMIR_SCALE_ENVELOPE_SCALING_ROWS`,
/// default 50k–400k), BOTH sides at EXACTLY the configured rows value
/// (never a mismatched N), on the same table/schema/loader, each side on
/// its own INDEPENDENT fresh fixture, with load / index-build / reopen
/// timings reported separately per side.
/// Summary points index into this array exactly; `skip_rest(from)` starts
/// at the first family that did not run.
pub(super) const SCALING_FAMILIES: &[&str] = &[
    "scaling_load",
    "scaling_scan_hot",
    "scaling_scan_snapshot_hot",
    "scaling_drain",
    "scaling_scan_post_drain",
    "scaling_reopen",
    "scaling_scan_cold",
    "scaling_reopen_snapshot",
    "scaling_scan_snapshot_cold",
    "scaling_create_index_regular",
    "scaling_create_index_sorted",
    "scaling_index_before_create",
    "scaling_index_before_load",
    "scaling_index_before_reopen",
    "scaling_flush",
    "scaling_gc_overlay",
    "scaling_env_after_load",
    "scaling_env_after_create",
    "scaling_env_after_reopen",
    "scaling_env_before_create",
    "scaling_env_before_load",
    "scaling_env_before_reopen",
];

/// Families that execute only for the batch/batch_tx loaders (`table`
/// preserves its old exact phase set and order).
pub(super) const BATCH_ONLY_FAMILIES: &[&str] = &["scaling_drain", "scaling_scan_post_drain"];

/// True iff the selected loader routes through the batch/batch_tx path.
pub(super) fn batch_route() -> bool {
    !matches!(loader(), Loader::Table)
}

/// Per-row-count overlay observations: the `overlay_len` measured
/// immediately before the hot list scan, immediately after the drain (the
/// post-drain list scan, batch/batch_tx loaders only), and immediately
/// before the cold list scan (`None` when that measurement never
/// succeeded).
#[derive(Default)]
pub(super) struct OverlayObs {
    pub(super) hot: Option<usize>,
    /// Drain-phase measurements (batch/batch_tx loaders only): the exact
    /// pre-drain overlay length observed by the drain phase itself (NOT
    /// inferred from the hot scan) and the FINAL post-drain overlay length
    /// after the last `drain_all` call.
    pub(super) pre: Option<usize>,
    pub(super) drain_post: Option<usize>,
    pub(super) post: Option<usize>,
    pub(super) cold: Option<usize>,
}
