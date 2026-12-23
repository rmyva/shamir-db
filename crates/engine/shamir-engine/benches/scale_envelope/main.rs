//! SCALE-ENVELOPE-1M (#2134): measured 1M-row scale envelope.
//!
//! Gated harness: dispatch-only. Without `SHAMIR_SCALE_ENVELOPE=1` the
//! binary prints one note line and exits 0 (never on a PR, never in the
//! per-PR matrix, never locally). CI only:
//!   cargo bench -p shamir-engine --bench scale_envelope
//!
//! HARNESS-DRIVEN (`bench_scale_tool::Harness`): the whole phase runner is
//! registered as ONE fixed-iteration async workload and `Harness::run`
//! drives it. There is NO hand-pinned manifest line (repo policy forbids
//! hand-editing the tracked workspace-root `bench-iters.txt`); if the
//! workload key is missing, the Harness JIT-calibrates it itself and later
//! writes its own generated entry. The measurement is ONE-SHOT and
//! destructive (each fixture is loaded with
//! N rows — default 1,000,000, minutes of writes — then MUTATED by
//! concurrent writers and DDL and finally physically dropped/reopened), so
//! the wrapper REFUSES `--calibrate`, `--scale` and `BENCH_SCALE` before
//! registering anything, and an in-workload once-guard means the FIRST
//! closure invocation (including the Harness's own untimed calibration
//! warm-up call) executes the destructive lifecycle EXACTLY once; every
//! subsequent closure invocation is a SILENT no-op (no output), so implicit
//! calibration may call it many times without repeating the lifecycle or
//! spamming output. Harness wall-time is NOT used as the measurement: every
//! phase keeps its own internal timing and reports through the unchanged
//! `SCALE_PHASE` / `SCALE_NOTE` / `SCALE_SUMMARY` lines below.
//!
//! Phases over disk-backed (fjall_raw) fixtures, rows = N (env
//! `SHAMIR_SCALE_ENVELOPE_ROWS`, default 1,000,000; smaller = smoke run):
//!   load — N realistic rows (id/city/qty scalars, title text, vec: a
//!          dim-64 f32 embedding list).
//!   create_index:<family> — regular (hash, online), unique, sorted, fts,
//!                           functional, vector. Each reports the DDL build
//!                           time (the DDL ITSELF only — writer shutdown and
//!                           join excluded) AND the longest single-row write
//!                           stall seen by a concurrent writer. The writer is
//!                           PACED (env `SHAMIR_SCALE_ENVELOPE_WRITE_INTERVAL_MS`,
//!                           default 8 ms) and CAPPED (env
//!                           `SHAMIR_SCALE_ENVELOPE_WRITER_MAX_ROWS`, default
//!                           2000 successful rows per DDL phase): after the
//!                           cap the writer stops issuing writes while the
//!                           DDL continues — a regular index phase can no
//!                           longer accumulate millions of writes or gigabytes
//!                           of allocator peak. IDs stay globally unique across
//!                           writer phases (one shared monotonic sequence, no
//!                           retry loops).
//!   load:<cfg>            — a FRESH independently loaded fixture per
//!                           reopen configuration below.
//!   create_index:<cfg>    — the config's index build(s); as above.
//!   reopen:<cfg>          — current cardinality sample (`count_before`),
//!                           journal-writer termination via BOTH public seams
//!                           (`RepoInstance::shutdown_clean` AND
//!                           `RepoInstance::seed_stop_journal_writer`, awaited
//!                           before drop), drop, reopen, then a REAL table
//!                           read (builder query through `TableManager::read`,
//!                           must return a record) AND a count
//!                           (`counter().get()`); `count_after` must equal
//!                           `count_before`, be > 0, and the read must be
//!                           non-empty. Plus verification that every expected
//!                           index is present and `Ready` in the index2
//!                           registry (a `Failed`/degraded restore is a
//!                           FAILURE). `rows` is the cardinality at reopen
//!                           start, not load N.
//! Reopen configurations (each a fresh fixture, timed separately):
//!   fts_only              — ranked FTS: on restart it RESCANS the data
//!                           store to rebuild its BM25 statistics.
//!   functional_only       — functional: rebuild is a NO-OP (values derived
//!                           on demand; see functional_backend::rebuild).
//!   vector_only           — vector (dim 64): CAN rebuild HNSW on restart
//!                           (snapshot first, rebuild fallback). NOT rebuilt
//!                           identically to the others (own restart contract,
//!                           reported separately).
//!   fts_functional_vector — all three together on one fixture.
//! Vector rows cutoff (memory-based): dim-64 f32 embeddings are ~256 B of
//! payload plus the HNSW graph; SKIPPED above the 4M-row memory envelope.
//! ONLY the vector family itself is skipped (`vector_only` also skips its
//! reopen; `fts_functional_vector` still measures and verifies the other two
//! families on reopen and reports the vector skip line).
//!
//! Stall measurement semantics: the DDL window is recorded as a time
//! interval (opens immediately before the DDL future is first polled, closes
//! when it resolves/times out). For EVERY write ATTEMPT the issue time is
//! captured; on SUCCESSFUL completion the latency is accounted as a stall
//! sample iff the attempt interval [issued, completed] INTERSECTS the DDL
//! window — including attempts issued during the DDL but completing after it
//! ends, and attempts issued before the DDL started but completing inside
//! it. An early warm-up success alone never satisfies the overlap check.
//! `writer_rows` on a DDL phase = successful writes whose COMPLETION fell
//! INSIDE the DDL window (the stall-population size);
//! `writer_total_rows` = ALL successful writes of the phase (warm-up, in-
//! window, capped leftovers). `status=ok` requires at least one successful
//! completion inside the window; zero gives `status=no_stall_sample`, which
//! IS a failed measurement (nonzero exit) but is NOT an unsuccessful build:
//! when the DDL itself succeeded and the writer task had no errors the
//! fixture stays valid and dependent DDL/reopen phases proceed normally.
//!
//! Indexed mode (env `SHAMIR_SCALE_ENVELOPE_MODE`, default `all`; strict:
//! any other value prints a `SCALE_ERROR` and exits nonzero BEFORE any
//! phase — no phase lines, no config note). The startup `SCALE_NOTE
//! note=config` gains the `mode` key. For each configuration in the order
//! `regular`, `unique`, `sorted`, `fts`, `functional`, `vector`,
//! `all_families` (all six together) a FRESH fixture runs, in order:
//!   create_index_empty:<cfg> — the configuration's index(es) built on the
//!                              EMPTY table via a dedicated bounded helper:
//!                              NO concurrent writer (the normal
//!                              `build_family` requires writer readiness
//!                              and an in-window stall sample and would not
//!                              work on an empty table), NO stall measured
//!                              (`writer_rows=0`, `stall_max_ms=0`), real
//!                              DDL, real time; the fixture open AND every
//!                              DDL share ONE absolute phase deadline; the
//!                              phase line still carries all standard
//!                              fields and counts as a successful
//!                              lifecycle step when `status=ok`.
//!   load_indexed:<cfg>       — N rows loaded through the SAME loader into
//!                              the indexed fixture; rows/sec, peak allocator
//!                              bytes and peak RSS; at the phase bound
//!                              `status=timeout` with `rows` = rows loaded
//!                              so far (the loader reports the partial
//!                              count) and the fixture is discarded.
//!   reopen_indexed:<cfg>     — the existing robust reopen logic (both public
//!                              shutdown seams, drop, reopen, real table
//!                              read, `count_after == count_before`, every
//!                              expected index `Ready`: classic
//!                              regular/unique/sorted via their dedicated
//!                              public existence checks, index2 families via
//!                              the registry).
//! A failed/timed-out phase discards the fixture and the dependent phases
//! of THAT configuration emit `skipped reason=prior_phase_failed` (also
//! after a failed load); every other configuration still executes
//! independently on its own fresh fixture.
//! The vector cutoff uses the target N before any DDL (the table is empty
//! at decision time): the `vector` configuration emits create/load/reopen
//! skipped lines (`reason=rows_above_vector_envelope`); `all_families`
//! still creates/loads/reopens the other five families and reports the
//! vector skip line (create + reopen expectation).
//!
//! Scaling mode (`SHAMIR_SCALE_ENVELOPE_MODE=scaling`): separates the two
//! hypotheses of the index-build recon (H-A: the MVCC overlay-winner merge
//! is superlinear at scan open; H-B: per-row backfill commits). Row counts
//! come from `SHAMIR_SCALE_ENVELOPE_SCALING_ROWS`, a STRICT comma-separated
//! u64 list (default `50000,100000,200000,400000`; empty, malformed, zero
//! or trailing/empty tokens print a `SCALE_ERROR` and exit nonzero BEFORE
//! any phase / the config note). For EACH row count n, on a FRESH fixture
//! (same shared loader, same row shape), in order, each as a standard
//! `SCALE_PHASE` line with `phase=scaling_<name>:<n>`:
//!   scaling_load:<n>                  — the shared loader (rows/sec; the
//!       summary point is the load phase record's own duration, no separate
//!       outer timer).
//!   scaling_scan_hot:<n>              — EVERY row enumerated through the
//!       PUBLIC streaming read `TableManager::list_stream(1000)` — the read
//!       path of the SORTED/INDEX2 backfills and the update/delete fallback
//!       (NOT claimed to be the regular online build's path). Counts rows
//!       AND bytes (`SCALE_NOTE note=scan_bytes`); only the enumeration is
//!       timed; counted rows must equal n. Immediately BEFORE the scan a
//!       true overlay measurement prints
//!       `SCALE_NOTE note=overlay_len phase=<p> n=<n> overlay_len=<m>
//!       durable_watermark=<w> last_committed=<v> stage=pre_drain` via
//!       the public `TableManager::mvcc_store()` / `overlay_len()` seam
//!       (with `durable_watermark` / `last_committed` from the public
//!       `RepoInstance::tx_gate()` / `RepoTxGate::durable_watermark()`
//!       and the store's `current_committed_version()`); MVCC absence/errors
//!       are a failed phase.
//!   scaling_scan_snapshot_hot:<n>     — SAME hot state enumerated through
//!       the PUBLIC `TableManager::mvcc_snapshot_stream(1000, v)` — the
//!       exact API the REGULAR online index build's phase-A backfill reads
//!       (`write_domain_online_index.rs`); `v` is the attached store's
//!       `current_committed_version()` (gate `last_committed`, NOT the
//!       durable watermark). Items are raw `(Bytes, Bytes)`; value `Bytes`
//!       lengths are summed as bytes. Rows must equal n.
//!   scaling_drain:<n>                — BATCH/BATCH_TX LOADERS ONLY: the
//!       bounded portion of the public seed route (`repo::prepare_seed`) —
//!       `quiesce_commits(30s)`, the public
//!       `repo.drainer().drain_all(&repo.core())` replay, and
//!       `flush_all_history` — under ONE absolute phase deadline (the seed
//!       route's catalogue/history verification walk is seed-specific and
//!       excluded); prints `SCALE_NOTE note=drain phase=<p> drained=<k>`.
//!       The `table` loader preserves its historical phases/order EXACTLY:
//!       drain AND the post-drain list scan below DO NOT execute for it
//!       (no phase lines, no skip lines, no summary points).
//!   scaling_scan_post_drain:<n>      — BATCH/BATCH_TX LOADERS ONLY:
//!       immediately after the drain the SAME overlay measurement prints
//!       `SCALE_NOTE note=overlay_len phase=<p> n=<n> overlay_len=<m>
//!       durable_watermark=<w> last_committed=<v> stage=post_drain`
//!       (via the public `TableManager::mvcc_store()` / `overlay_len()`
//!       seam, the public `RepoInstance::tx_gate()` /
//!       `RepoTxGate::durable_watermark()` and the store's
//!       `current_committed_version()`), then EVERY row is
//!       enumerated through `TableManager::list_stream(1000)` on the
//!       DRAINED (pre-reopen) fixture. No additional watermark await runs
//!       between the post-drain overlay note and the scan. Rows must equal n.
//!   scaling_reopen:<n>                — the COLD state comes from CLOSE +
//!       REOPEN, NOT gc_overlay_to: the robust shared reopen routine
//!       (pre-shutdown cardinality sample, counter persist, BOTH public
//!       shutdown seams — `shutdown_clean` then `seed_stop_journal_writer`
//!       — drop, reopen, `count_after == count_before`, count > 0 — timed
//!       as one phase; when expected index tokens are EMPTY (the ordinary
//!       cold-scan reopen) NO readiness row read runs on the reopened
//!       instance, so the cold list scan below is the FIRST data read
//!       after that open (the strict full-row scan itself proves data
//!       readability); it RETURNS the reopened fixture
//!       for the phases below.
//!   scaling_reopen_snapshot:<n>       — a SECOND full close/drop/reopen of
//!       that same fixture so EVERY scan labelled cold runs on its OWN
//!       freshly reopened instance: after the reopened instance served the
//!       cold list scan it is shut down again (both public seams, drop) and
//!       reopened once more; the snapshot cold scan below is the FIRST scan
//!       after THAT open (no shared warmed instance).
//!   scaling_scan_cold:<n>             — the same `list_stream(1000)` full
//!       enumeration on the REOPENED fixture, overlay_len noted immediately
//!       before (a non-zero value is reported as the actual m).
//!   scaling_scan_snapshot_cold:<n>    — the same `mvcc_snapshot_stream`
//!       enumeration in the cold state.
//!   scaling_create_index_regular:<n> / scaling_create_index_sorted:<n>
//!       — ONE `CREATE INDEX` each via the no-writer build helper, one
//!       deadline each, DDL time measured from the ACTUAL DDL call (after
//!       `get_table` and build dispatch), on the reopened fixture. A failed
//!       regular build skips the sorted build. NO concurrent writer, NO
//!       stall measurement. This IS the index-AFTER-load scenario the
//!       `scaling_index_before_*` families below contrast against.
//!   scaling_index_before_create:<n> / scaling_index_before_load:<n> /
//!       scaling_index_before_reopen:<n>
//!       — the SAME-TABLE index-BEFORE-bulk-load scenario on an INDEPENDENT
//!       fresh fixture per n (same row shape, same loader, same n): the
//!       REGULAR index is created on the EMPTY table via `build_index_empty`
//!       (separate index-build time; genuinely an index BEFORE any row),
//!       then the shared loader bulk-loads n rows INTO the already-indexed
//!       fixture via `load_indexed` (load time; the index is maintained
//!       during the load), then `reopen_scaling` closes and reopens that
//!       fixture (reopen time including the index restore on open; the
//!       regular index must be present/`Ready` after reopen — expected
//!       tokens checked), at the
//!       same row counts as the after-load scenario above.
//!   DEDICATED index-order PAIR at the STEP-1 row count (AFTER the whole
//!       sweep, independent of it): `scaling_env_after_load:<rows>@sfx` /
//!       `scaling_env_after_create:<rows>@sfx` /
//!       `scaling_env_after_reopen:<rows>@sfx` vs
//!       `scaling_env_before_create:<rows>@sfx` /
//!       `scaling_env_before_load:<rows>@sfx` /
//!       `scaling_env_before_reopen:<rows>@sfx`, where <rows> is the
//!       configured `SHAMIR_SCALE_ENVELOPE_ROWS` value (default 1,000,000)
//!       — NOT a sweep point from `SHAMIR_SCALE_ENVELOPE_SCALING_ROWS`
//!       (default 50k–400k). BOTH sides use EXACTLY the same N (never a
//!       mismatched N) on the SAME table/schema/loader, each side on its
//!       own INDEPENDENT fresh fixture (one side's failure never skips the
//!       other, and a failed sweep never skips the pair): the AFTER side
//!       loads `rows` (load time), builds the REGULAR index AFTER the load
//!       via `build_index_empty` (index-build time), and closes/reopens
//!       with the index `Ready` verified (reopen time); the BEFORE side
//!       builds the REGULAR index on the EMPTY table
//!       (`build_index_empty`, index-build time), bulk-loads the SAME
//!       `rows` into that indexed fixture via the shared loader (load
//!       time), and closes/reopens with the index `Ready` verified (reopen
//!       time). Load, index-build and reopen timings are reported
//!       SEPARATELY for both sides; the summary pair of names appears in
//!       the `SCALE_SUMMARY mode=scaling` lines as
//!       `scaling_env_after_load/create/reopen` and
//!       `scaling_env_before_create/load/reopen`.
//!   scaling_flush:<n> / scaling_gc_overlay:<n> — OPT-IN (env
//!       `SHAMIR_SCALE_ENVELOPE_SCALING_GC`, only the exact value `1`;
//!       default OFF): the MVCC overlay GC runs on an INDEPENDENT fresh
//!       fixture per n (loaded, load recorded as `scaling_gc_load:<n>`),
//!       never on the reopen fixture above, and its failure never affects
//!       the default path. `scaling_flush:<n>` times the two shutdown
//!       seams EACH ON ITS OWN under one phase deadline —
//!       `SCALE_NOTE note=shutdown_clean phase=<p> elapsed_ms=<f>` and
//!       `SCALE_NOTE note=journal_stop phase=<p> elapsed_ms=<f>` — with the
//!       SUM as the phase record total. `scaling_gc_overlay:<n>` obtains
//!       the actual durable watermark via `RepoInstance::tx_gate()` /
//!       `RepoTxGate::durable_watermark()` (untimed), notes overlay_len
//!       (`stage=pre_gc`), then times ONLY the synchronous
//!       `MvccStore::gc_overlay_to(watermark)` loop (watermark/table
//!       lookup and record printing excluded), notes overlay_len after
//!       (`stage=post_gc`; a non-zero post-GC length also prints
//!       `SCALE_NOTE note=overlay_not_drained ...`). Both phases have their
//!       own deadline; the GC only runs for n <=
//!       `SHAMIR_SCALE_ENVELOPE_SCALING_GC_MAX_ROWS` (default 100000);
//!       above the cutoff BOTH phases are skipped with
//!       `reason=gc_above_max_rows` and NO fixture is created. In default
//!       mode BOTH phases are skipped per n with
//!       `status=skipped reason=gc_disabled` so every expected phase line
//!       is still known.
//! Loader selection (env `SHAMIR_SCALE_ENVELOPE_LOADER`, STRICT: absence or
//! `table` / `batch` / `batch_tx`; any other value prints a `SCALE_ERROR`
//! and exits nonzero BEFORE any phase, and the startup `SCALE_NOTE
//! note=config` gains the `loader` key):
//!   table    — the historical per-row `TableManager::insert` loader; phase
//!              names and behavior UNCHANGED: the scaling sequence for the
//!              table loader is exactly load → overlay note → hot list
//!              scan → hot snapshot scan → reopen → cold overlay note →
//!              cold list scan → cold snapshot scan → DDLs (→ opt-in GC);
//!              `scaling_drain` and `scaling_scan_post_drain` DO NOT
//!              execute (and emit NO lines) for `table`.
//!   batch    — ONE builder-typed insert op per 1000 rows (`shamir-query-
//!              builder` `Batch`/`insert`/`doc`, same row shape, no hand-
//!              built JSON), each batch awaited through the PRODUCTION
//!              batch execute route: the engine seam under the server's
//!              `DbRequest::Execute` → `execute_with_rid`
//!              (`db_handler/repo_admin/execute.rs`) →
//!              `ShamirDb::execute_with_policy_and_repo_observer_and_cancel`
//!              (`crates/engine/shamir-db/.../execute/repo_admin/db_execute.rs`)
//!              → `query::batch::execute_batch`. Batch-level facts observed:
//!              `BatchRequest.transactional` is FALSE, but that does NOT mean
//!              request-level isolation: the single Insert op's non-tx branch
//!              of `run_insert_arm` opens an IMPLICIT batch tx via
//!              `begin_implicit_batch_tx` (which explicitly picks
//!              `IsolationLevel::Snapshot`) and commits once per insert
//!              op/chunk. The fixture repo is `BoxRepoFactory::fjall_raw` →
//!              `from_factory` (wal_dir `Some`) → `DurabilityPolicy::default()`
//!              ⇒ `WalCommitTier::Buffered` (file-WAL ⇒ effective tier
//!              Buffered). The resolver is a bench
//!              `BatchResolver` over the fixture's `RepoInstance` via the
//!              PUBLIC `RepoInstance::core()`; the server-side `ExecPolicy`
//!              access gate is represented by a named always-allow
//!              `AccessGate` (the bench measures execution, not ACLs).
//!   batch_tx — the SAME 1000-row chunks, each ONE explicit `Snapshot`
//!              transaction (`open_interactive_tx` at `IsolationLevel::Snapshot`
//!              → `execute_in_open_tx` → `commit_interactive_tx`, one
//!              transaction per chunk) — the
//!              engine seam under the server's `TxBegin/TxExecute/TxCommit`
//!              route (`tx_handlers.rs`). IS reachable from this bench:
//!              all three fns are public re-exports of
//!              `shamir_engine::query::batch` and the repo core comes from
//!              the public `RepoInstance::core()` — no server private
//!              method and no visibility widening. One transaction per
//!              1000 rows; an execute error drops the `TxContext` =
//!              rollback.
//! Route-tagged phase names: indexed mode's `load_indexed:<cfg>` and EVERY
//! scaling phase name — including the hot scan phases AND every
//! early-failure skip record — gain the suffix `@batch` / `@batch_tx`
//! AFTER the row count (e.g. `scaling_load:50000@batch`); `table` keeps
//! the historical names. SCALE_SUMMARY family grouping is unchanged
//! (families are prefix-matched, not name-matched).
//!
//! A failed/timed-out phase emits `status=skipped reason=prior_phase_failed`
//! for the remaining phases of THAT n; the next n still runs on its own
//! fresh fixture. After the last n, ONE `SCALE_SUMMARY mode=scaling` line
//! per phase family lists the successful `n:ms` pairs (ms with 3 decimals,
//! fractional/untruncated) and the exponent fit between the first and last
//! successful point computed from the untruncated positive floating times
//! (`ln(t_last/t_first) / ln(n_last/n_first)`, two decimals, `unavailable`
//! only when fewer than two points, a degenerate endpoint or a time <= 0).
//! EVERY represented family — including the new `scaling_drain` and
//! `scaling_scan_post_drain` — carries the exponent fit.
//! The FIVE scan-family summaries (`scaling_scan_hot`,
//! `scaling_scan_snapshot_hot`, `scaling_scan_post_drain`,
//! `scaling_scan_cold`, `scaling_scan_snapshot_cold`) each additionally carry
//! `overlay_len=n:m,...` — per row count n, the overlay_len measured
//! immediately before that scan state (the hot scans carry the hot
//! value, `scaling_scan_post_drain` the post-drain value measured on the
//! drained pre-reopen fixture, the cold scans the value measured on the
//! reopened fixture) so the before-scan overlay depth is unambiguous for
//! every read path; all other families
//! print `overlay_len=-`. The snapshot scans are timed from BEFORE the
//! stream is opened, because opening collects the overlay winners. Modes `all` and `indexed` are unchanged except their
//! docs no longer overclaim the scan path.
//!
//! Every phase is bounded by ONE absolute deadline
//! `SHAMIR_SCALE_ENVELOPE_PHASE_SECS` (default 1800) shared across EVERY
//! await in the phase (setup, writer-ready wait, cardinality sample, DDL,
//! writer stop/join, shutdown, reopen) via `timeout_at`. There is NO
//! post-deadline reap wait: if the writer task has not finished by the
//! single deadline it is aborted (nonblocking, never claimed "stopped") and
//! the phase is `status=timeout`. Any writer insert error, readiness-channel
//! closure/timeout, writer task panic/JoinError, or join timeout makes the
//! phase failed/timeout — never `ok` — and the fixture is DISCARDED (a
//! failed insert may have mutated storage). A fixture whose load or any
//! mutating phase errored/timed out is NEVER reused: remaining DDL phases on
//! it become `status=skipped reason=prior_ddl_failed` (or `load_failed`),
//! dropped, fresh fixtures only. Load failures/timeouts are failed phases
//! (`status=ok` always carries `reason=-`).
//!
//! Memory per phase: `peak_bytes` is `shamir_bench_utils::peak_mem` — the
//! allocator LIVE bytes watermark (NOT OS RSS); `peak_rss_kib` is the Linux
//! process high-water RSS from `/proc/self/status` (`VmHWM`), `unavailable`
//! on non-Linux. Both appear on every line and the aggregate.
//!
//! Machine-readable phase line (one per phase, stdout; every line carries
//! ALL fields):
//!   SCALE_PHASE phase=<p> family=<f|-> status=<ok|error|timeout|skipped| \
//!     no_stall_sample> rows=<n> writer_rows=<n> writer_total_rows=<n> \
//!     elapsed_ms=<n> rows_per_sec=<f> stall_max_ms=<f> peak_bytes=<n> \
//!     peak_rss_kib=<n|unavailable> reason=<r|->
//! A startup `SCALE_NOTE note=config` line prints rows, phase deadline,
//! write interval, writer cap and the vector envelope. The final
//! `phase=peak_mem` line reflects prior failures (`status=error reason=
//! run_failed` when any phase failed). Failure marking is centralized in the
//! record printer: any status other than `ok`/intentional `skipped` makes
//! the final exit NONZERO, so no phase error can accidentally exit 0. The
//! process exits NONZERO after printing all results if ANY phase failed,
//! timed out, lacked an in-window stall sample, or failed readiness; every
//! expected phase emits a line even after an early stop. A SCAN phase that
//! hits its phase deadline records the ACTUAL rows enumerated so far (a
//! counter shared between the scan loop and the record), never zero. Non-phase
//! diagnostics use the distinct prefixes `SCALE_NOTE` and `SCALE_ERROR`; the
//! `SCALE_PHASE` line stays authoritative.

#[path = "build.rs"]
mod build;
#[path = "fixture.rs"]
mod fixture;
#[path = "indexed.rs"]
mod indexed;
#[path = "model.rs"]
mod model;
#[path = "reopen.rs"]
mod reopen;
#[path = "writer.rs"]
mod writer;

use std::sync::atomic::AtomicU64;
use std::sync::Arc;

use self::build::{build_family, build_index_empty, BuildOutcome};
use self::fixture::{
    flush_repo, gc_overlay_phase, load_fixture, load_fixture_timed, overlay_len_note,
    reopen_scaling, scan_all_rows, scan_snapshot_rows,
};
use self::model::{
    env_u64, init_loader, loader_suffix, parse_loader, phase_bound, scaling_gc_enabled,
    scaling_gc_max_rows, skipped_line, Run, DEFAULT_ROWS, VECTOR_DIM, VECTOR_MAX_ROWS,
};
use self::reopen::drain_scaling;
use self::writer::{pace_from_env, WriterPace};
use tokio::time::Instant;

/// Real bench entry point: the tracked wrapper
/// `benches/durability/scale_envelope.rs` owns `fn main` and the peak
/// allocator installation, then dispatches here.
pub async fn run() {
    if std::env::var("SHAMIR_SCALE_ENVELOPE").as_deref() != Ok("1") {
        println!("skipping the scale-envelope harness; set SHAMIR_SCALE_ENVELOPE=1 to enable it");
        return;
    }
    let rows = env_u64("SHAMIR_SCALE_ENVELOPE_ROWS", DEFAULT_ROWS);
    let pace: WriterPace = pace_from_env();
    // Strict mode parsing: only ABSENCE defaults to `all`; any present but
    // invalid value (including non-Unicode, never printed) fails BEFORE any
    // phase runs.
    let mode = match std::env::var("SHAMIR_SCALE_ENVELOPE_MODE") {
        Ok(ref m) if m == "all" => "all",
        Ok(ref m) if m == "indexed" => "indexed",
        Ok(ref m) if m == "scaling" => "scaling",
        // Empty/whitespace present is treated the SAME as absent: default
        // `all` (only a genuinely invalid value hard-fails).
        Ok(ref m) if m.trim().is_empty() => "all",
        Ok(other) => {
            println!(
                "SCALE_ERROR error=invalid_mode value={other} \
                 accepted=all,indexed,scaling env=SHAMIR_SCALE_ENVELOPE_MODE"
            );
            std::process::exit(1);
        }
        Err(std::env::VarError::NotPresent) => "all",
        Err(_) => {
            println!(
                "SCALE_ERROR error=invalid_mode value=<non_unicode> \
                 accepted=all,indexed,scaling env=SHAMIR_SCALE_ENVELOPE_MODE"
            );
            std::process::exit(1);
        }
    };
    // Strict loader parsing BEFORE the config note (and before any phase):
    // only absence / table / batch / batch_tx are accepted.
    let loader = match parse_loader() {
        Ok(l) => l,
        Err(e) => {
            println!("SCALE_ERROR {e}");
            std::process::exit(1);
        }
    };
    init_loader(loader);
    // Strict scaling-rows parsing BEFORE the config note (and before any
    // phase): empty, malformed, zero or empty-token lists fail here.
    let scaling_rows = if mode == "scaling" {
        match model::parse_scaling_rows() {
            Ok(v) => v,
            Err(e) => {
                println!(
                    "SCALE_ERROR error=invalid_scaling_rows {e} \
                     env=SHAMIR_SCALE_ENVELOPE_SCALING_ROWS \
                     default=50000,100000,200000,400000"
                );
                std::process::exit(1);
            }
        }
    } else {
        Vec::new()
    };
    println!(
        "SCALE_NOTE note=config mode={mode} loader={} rows={rows} phase_secs={} \
         write_interval_ms={} writer_max_rows={} vector_max_rows={VECTOR_MAX_ROWS} \
         vector_dim={VECTOR_DIM} scaling_gc={} scaling_gc_max_rows={}",
        loader.name(),
        phase_bound().as_secs(),
        pace.interval_ms,
        pace.max_rows,
        scaling_gc_enabled(),
        scaling_gc_max_rows(),
    );
    let mut run = Run::new();
    if mode == "indexed" {
        indexed::run_indexed(&mut run, rows).await;
    } else if mode == "scaling" {
        run_scaling(&mut run, &scaling_rows, rows).await;
    } else {
        // Main fixture: load once, then all six DDL families. After the FIRST
        // failed (errored/timed-out/writer-broken) family the fixture is dirty
        // and never reused: remaining families emit skipped records and the
        // fixture is dropped. `no_stall_sample` is a failed MEASUREMENT (nonzero
        // exit) but a successful BUILD — the fixture stays usable.
        let families = ["regular", "unique", "sorted", "fts", "functional", "vector"];
        let fixture = load_fixture(&mut run, "load", rows).await;
        let id_seq = Arc::new(AtomicU64::new(1_000_000_000));
        match &fixture {
            Some(fixture) => {
                let repo = &fixture.repo;
                let mut fixture_usable = true;
                for f in families {
                    if !fixture_usable {
                        skipped_line(&mut run, "create_index", f, "prior_ddl_failed", 0);
                        continue;
                    }
                    // The vector cutoff is decided INSIDE build_family, from the
                    // cardinality sampled AFTER writer readiness.
                    let outcome = build_family(
                        &mut run,
                        repo,
                        "create_index",
                        f,
                        Some(f),
                        Arc::clone(&id_seq),
                        pace.clone(),
                    )
                    .await;
                    if outcome == BuildOutcome::Failed {
                        fixture_usable = false;
                    }
                }
            }
            None => {
                // Dirty after partial work — never reused; dependents become
                // machine-readable skipped records.
                for f in families {
                    skipped_line(&mut run, "create_index", f, "load_failed", 0);
                }
            }
        }
        drop(fixture);

        // Reopen configurations: fresh fixture each, separately reported;
        // failures never poison the others.
        reopen::reopen_config(&mut run, "fts_only", &["fts"], rows, pace.clone()).await;
        reopen::reopen_config(
            &mut run,
            "functional_only",
            &["functional"],
            rows,
            pace.clone(),
        )
        .await;
        reopen::reopen_config(&mut run, "vector_only", &["vector"], rows, pace.clone()).await;
        reopen::reopen_config(
            &mut run,
            "fts_functional_vector",
            &["fts", "functional", "vector"],
            rows,
            pace.clone(),
        )
        .await;
    } // mode == "all"

    // Aggregate: max per-phase allocator watermark; RSS is the process
    // high-water mark Linux tracks across the whole run. The aggregate
    // REFLECTS prior failures: a run with any failed phase reports
    // `status=error reason=run_failed` here too.
    let rss = match model::peak_rss_kib() {
        Some(kib) => kib.to_string(),
        None => "unavailable".to_string(),
    };
    let (status, reason) = if run.failed() {
        ("error", "run_failed")
    } else {
        ("ok", "-")
    };
    println!(
        "SCALE_PHASE phase=peak_mem family=- status={status} rows=0 writer_rows=0 \
         writer_total_rows=0 elapsed_ms=0 rows_per_sec=0 stall_max_ms=0 \
         peak_bytes={} peak_rss_kib={rss} reason={reason}",
        run.peak_max(),
    );
    // A successful exit must PROVE every required phase completed: nonzero
    // when any phase failed/timed out/had no in-window stall sample/failed
    // readiness. `no_stall_sample` is a failed measurement and exits nonzero
    // even though the fixture itself stayed valid.
    if run.failed() {
        std::process::exit(1);
    }
}

// The scaling phase families, the batch-only families and the per-count
// overlay observations now live in `model.rs` (they are shared summary/
// reporting state); `print_scaling_summaries` below stays here.

/// True iff the selected loader routes through the batch/batch_tx path.
fn batch_route() -> bool {
    model::batch_route()
}

/// Print ONE `SCALE_SUMMARY mode=scaling` line per phase family: the
/// measured `n:ms` pairs of the SUCCESSFUL phases (ms with 3 decimals), the
/// endpoint-only exponent fit, and — on ALL FIVE scan families (list AND
/// snapshot, hot AND cold) — the `overlay_len=n:...` field (see
/// `OverlayObs` and the `model.rs` field helpers): per row count n, the
/// overlay_len measured immediately before the hot scans (`hot`),
/// immediately after the drain (`post`, batch/batch_tx loaders only), and
/// immediately before the cold scans (`cold`); every other family carries
/// `overlay_len=-`.
fn print_scaling_summaries(ns: &[u64], points: &[Vec<(u64, f64)>], obs: &[model::OverlayObs]) {
    for (fam, pts) in model::SCALING_FAMILIES.iter().zip(points.iter()) {
        // The `table` loader preserves its historical output EXACTLY: the
        // batch-only drain and post-drain families emit NO summary lines
        // for it.
        if !batch_route() && model::BATCH_ONLY_FAMILIES.contains(fam) {
            continue;
        }
        let pairs = pts
            .iter()
            .map(|(n, ms)| format!("{n}:{ms:.3}"))
            .collect::<Vec<_>>()
            .join(",");
        let pairs = if pairs.is_empty() {
            "-".to_string()
        } else {
            pairs
        };
        let overlay = match *fam {
            "scaling_scan_hot" | "scaling_scan_snapshot_hot" => {
                model::overlay_field(ns, obs, |o| o.hot)
            }
            "scaling_drain" => model::drain_overlay_field(ns, obs),
            "scaling_scan_post_drain" => model::overlay_field(ns, obs, |o| o.post),
            "scaling_scan_cold" | "scaling_scan_snapshot_cold" => {
                model::overlay_field(ns, obs, |o| o.cold)
            }
            _ => "-".to_string(),
        };
        println!(
            "SCALE_SUMMARY mode=scaling phase={fam} points={pairs} exponent={} \
             overlay_len={overlay}",
            model::fit_exponent(pts)
        );
    }
}

/// One row count's scaling phases on a FRESH fixture. A failed/timed-out
/// phase emits `status=skipped reason=prior_phase_failed` for the remaining
/// phases of THIS count (suffix-tagged for batch/batch_tx; the `table`
/// loader never emits skip records for the batch-only drain/post-drain
/// families); the next count still runs on its own fixture.
/// Successful phase timings land in `points[family_index]` as `(n, ms: f64)`.
async fn scaling_count(
    run: &mut Run,
    n: u64,
    points: &mut [Vec<(u64, f64)>],
    overlay: &mut model::OverlayObs,
) {
    // The load summary point is the load phase RECORD's duration — no
    // separate outer timer around `load_fixture_timed`.
    let sfx = loader_suffix();
    let skip_rest = |run: &mut Run, from: usize| {
        // Only the per-sweep families (indices 0..=15) — the final six
        // `scaling_env_*` families are the DEDICATED pair that runs once
        // after the whole sweep regardless of sweep failures, so they are
        // never emitted here (and never duplicated if a sweep n == `rows`).
        let sweep_families = &model::SCALING_FAMILIES[..model::SCALING_FAMILIES.len() - 6];
        for f in &sweep_families[from..] {
            // The `table` loader preserves its old EXACT phase set: the
            // batch-only drain and post-drain families emit NO lines.
            if !batch_route() && model::BATCH_ONLY_FAMILIES.contains(f) {
                continue;
            }
            skipped_line(run, &format!("{f}:{n}{sfx}"), "-", "prior_phase_failed", 0);
        }
    };
    let load_phase = format!("scaling_load:{n}{sfx}");
    let (loaded, load_ms) = load_fixture_timed(run, &load_phase, n).await;
    let Some(fixture) = loaded else {
        skip_rest(run, 1);
        return;
    };
    points[0].push((n, load_ms));

    // Hot scan: immediately after the load, MVCC overlay winners pending.
    // True overlay depth measured via `mvcc_store().overlay_len()` first.
    let hot_phase = format!("scaling_scan_hot:{n}{sfx}");
    // ONE absolute deadline shared by the note lookup and the scan phase:
    // the note's `get_table` is bounded and the scan is never an unbounded
    // inter-phase await.
    let hot_deadline = Instant::now() + phase_bound();
    let Some(hot_overlay) = overlay_len_note(run, &fixture.repo, &hot_phase, n, hot_deadline).await
    else {
        skip_rest(run, 2);
        return;
    };
    let hot = scan_all_rows(run, &hot_phase, &fixture.repo, n, hot_deadline).await;
    // Stored IMMEDIATELY after the pre-scan measurement (before the scan
    // itself), so the summary records the true pre-scan overlay even when a
    // later phase of this count fails.
    overlay.hot = Some(hot_overlay);
    let Some(hot_ms) = hot else {
        skip_rest(run, 2);
        return;
    };
    points[1].push((n, hot_ms));
    let snap_hot = scan_snapshot_rows(
        run,
        &format!("scaling_scan_snapshot_hot:{n}{sfx}"),
        &fixture.repo,
        n,
    )
    .await;
    let Some(snap_hot_ms) = snap_hot else {
        skip_rest(run, 3);
        return;
    };
    points[2].push((n, snap_hot_ms));

    // Drain phase BEFORE the reopen (BATCH/BATCH_TX loaders only; the
    // `table` loader keeps its historical phase set and falls straight
    // through to the reopen): the bounded public seed route —
    // `quiesce_commits`, the public `repo.drainer().drain_all(&repo.core())`
    // replay, `flush_all_history` — under ONE absolute phase deadline.
    if batch_route() {
        // The drain returns its own elapsed ms plus the EXACT pre-drain and
        // final post-drain overlay lengths it measured (never inferred from
        // the hot scan).
        let drain = drain_scaling(run, &format!("scaling_drain:{n}{sfx}"), &fixture.repo).await;
        let Some(drain) = drain else {
            skip_rest(run, 4);
            return;
        };
        points[3].push((n, drain.elapsed_ms));
        overlay.pre = Some(drain.pre_overlay_len);
        overlay.drain_post = Some(drain.post_overlay_len);

        // Post-drain list scan on the DRAINED (pre-reopen) fixture: true
        // overlay_len noted immediately before (its own bounded lookup, not
        // on the scan's deadline); a NON-ZERO value is reported as the
        // actual m (the drain is expected to have emptied the overlay).
        let post_phase = format!("scaling_scan_post_drain:{n}{sfx}");
        let post_deadline = Instant::now() + phase_bound();
        let Some(post_overlay) =
            overlay_len_note(run, &fixture.repo, &post_phase, n, post_deadline).await
        else {
            skip_rest(run, 5);
            return;
        };
        let post = scan_all_rows(run, &post_phase, &fixture.repo, n, post_deadline).await;
        // Recorded before the scan itself, as on the hot/cold sides.
        overlay.post = Some(post_overlay);
        let Some(post_ms) = post else {
            skip_rest(run, 5);
            return;
        };
        points[4].push((n, post_ms));
    }

    // Cold state via CLOSE + REOPEN (NOT gc_overlay_to): the robust shared
    // reopen routine — cardinality sample, counter persist, BOTH public
    // shutdown seams, drop, reopen, count parity (NO row read when no
    // indexes are expected — the cold scan below is the first data read) —
    // returns
    // the reopened fixture for the cold scans and the DDL phases.
    let Some((fixture, reopen_ms)) =
        reopen_scaling(run, &format!("scaling_reopen:{n}{sfx}"), fixture, &[]).await
    else {
        skip_rest(run, 6);
        return;
    };
    points[5].push((n, reopen_ms));

    // Cold list scan: first scan after the reopen above.
    let cold_phase = format!("scaling_scan_cold:{n}{sfx}");
    // Same single shared per-phase deadline as the hot side.
    let cold_deadline = Instant::now() + phase_bound();
    let Some(cold_overlay) =
        overlay_len_note(run, &fixture.repo, &cold_phase, n, cold_deadline).await
    else {
        skip_rest(run, 7);
        return;
    };
    let cold = scan_all_rows(run, &cold_phase, &fixture.repo, n, cold_deadline).await;
    // As above: recorded before the scan, not after the whole group.
    overlay.cold = Some(cold_overlay);
    let Some(cold_ms) = cold else {
        skip_rest(run, 7);
        return;
    };
    points[6].push((n, cold_ms));

    // The snapshot cold scan gets its OWN freshly reopened instance: shut
    // the instance that served the list scan down AGAIN (both public seams
    // inside `reopen_scaling`) and reopen once more; the snapshot scan below
    // is the first scan after that second open.
    let Some((fixture, reopen_snap_ms)) = reopen_scaling(
        run,
        &format!("scaling_reopen_snapshot:{n}{sfx}"),
        fixture,
        &[],
    )
    .await
    else {
        skip_rest(run, 8);
        return;
    };
    points[7].push((n, reopen_snap_ms));
    let snap_cold = scan_snapshot_rows(
        run,
        &format!("scaling_scan_snapshot_cold:{n}{sfx}"),
        &fixture.repo,
        n,
    )
    .await;
    let Some(snap_cold_ms) = snap_cold else {
        skip_rest(run, 9);
        return;
    };
    points[8].push((n, snap_cold_ms));
    // DDL WITHOUT any concurrent writer: one absolute deadline each, DDL
    // time measured from the actual DDL call; the sorted build is skipped
    // after a failed regular build.
    let regular = build_index_empty(
        run,
        &fixture.repo,
        &format!("scaling_create_index_regular:{n}{sfx}"),
        "regular",
        n,
        Instant::now() + phase_bound(),
    )
    .await;
    let Some(reg_ms) = regular else {
        // Only the sorted build is a dependent of the regular build on THIS
        // fixture. The index-BEFORE scenario is INDEPENDENT (own fresh
        // fixture) and MUST still run; the GC scenario likewise.
        skipped_line(
            run,
            &format!("scaling_create_index_sorted:{n}{sfx}"),
            "-",
            "prior_phase_failed",
            0,
        );
        drop(fixture);
        indexed::scaling_index_before(run, n, points).await;
        scaling_gc(run, n, points).await;
        return;
    };
    points[9].push((n, reg_ms));
    let sorted = build_index_empty(
        run,
        &fixture.repo,
        &format!("scaling_create_index_sorted:{n}{sfx}"),
        "sorted",
        n,
        Instant::now() + phase_bound(),
    )
    .await;
    if let Some(sorted_ms) = sorted {
        points[10].push((n, sorted_ms));
    }
    drop(fixture);

    // Index-BEFORE-bulk-load scenario on an INDEPENDENT fresh fixture
    // (failure here never affects the reopen fixture above, already dropped);
    // implemented beside the indexed mode's empty-first machinery it reuses.
    indexed::scaling_index_before(run, n, points).await;

    // Opt-in MVCC overlay GC on an INDEPENDENT fresh fixture; failure here
    // never affects the default reopen fixture above (it was already
    // measured and dropped). Default mode: both phases skipped per n.
    scaling_gc(run, n, points).await;
}

/// The opt-in GC sub-flow for ONE row count (`scaling_flush:<n>` and
/// `scaling_gc_overlay:<n>` families, indices 14 and 15). OFF by default
/// (`SHAMIR_SCALE_ENVELOPE_SCALING_GC` != "1"): both phases emit
/// `status=skipped reason=gc_disabled` phase lines so every expected phase
/// is known. When enabled, only n <= `SHAMIR_SCALE_ENVELOPE_SCALING_GC_MAX_ROWS`
/// runs: an independent fresh fixture is loaded, `scaling_flush` times the
/// two shutdown seams SEPARATELY (notes; total on the phase record), then
/// `scaling_gc_overlay` times ONLY the `gc_overlay_to` loop at the actual
/// durable watermark. Above the cutoff both phases are skipped with
/// `reason=gc_above_max_rows` and no fixture is created.
async fn scaling_gc(run: &mut Run, n: u64, points: &mut [Vec<(u64, f64)>]) {
    // Both GC phases always share the same fate for a given n.
    let skip_both = |reason: &str, run: &mut Run| {
        for f in ["scaling_flush", "scaling_gc_overlay"] {
            skipped_line(run, &format!("{f}:{n}{}", loader_suffix()), "-", reason, 0);
        }
    };
    if !scaling_gc_enabled() {
        skip_both("gc_disabled", run);
        return;
    }
    let max_rows = scaling_gc_max_rows();
    if n > max_rows {
        println!(
            "SCALE_NOTE note=gc_skipped phase=scaling_gc_overlay:{n}{} n={n} \
             max_rows={max_rows} reason=gc_above_max_rows",
            loader_suffix()
        );
        skip_both("gc_above_max_rows", run);
        return;
    }
    let (loaded, _load_ms) =
        load_fixture_timed(run, &format!("scaling_gc_load:{n}{}", loader_suffix()), n).await;
    let Some(fixture) = loaded else {
        skip_both("prior_phase_failed", run);
        return;
    };
    let Some(flush_ms) = flush_repo(
        run,
        &format!("scaling_flush:{n}{}", loader_suffix()),
        &fixture.repo,
    )
    .await
    else {
        skipped_line(
            run,
            &format!("scaling_gc_overlay:{n}{}", loader_suffix()),
            "-",
            "prior_phase_failed",
            0,
        );
        return;
    };
    points[14].push((n, flush_ms));
    let gc_ms = gc_overlay_phase(
        run,
        &format!("scaling_gc_overlay:{n}{}", loader_suffix()),
        &fixture.repo,
        n,
    )
    .await;
    drop(fixture);
    if let Some(gc_ms) = gc_ms {
        points[15].push((n, gc_ms));
    }
}

/// The scaling mode: for EACH configured sweep row count a fresh fixture
/// runs the first sixteen phase families (drain + post-drain scan only for the
/// batch/batch_tx loaders, between the hot snapshot scan and the reopen;
/// after the after-load DDLs the index-BEFORE trio runs on its own
/// independent fixture (always, even after a failed regular build), then
/// the last two — the opt-in GC flush/overlay pair — on another independent
/// fixture; AFTER the whole sweep the DEDICATED index-order PAIR runs once
/// at the STEP-1 row count `SHAMIR_SCALE_ENVELOPE_ROWS` (default 1,000,000)
/// — `scaling_env_after_*` vs `scaling_env_before_*`, both sides at EXACTLY
/// that rows value on the same table/schema/loader, independent fixtures);
/// afterwards ONE SCALE_SUMMARY per family.
pub async fn run_scaling(run: &mut Run, ns: &[u64], rows: u64) {
    let mut points: Vec<Vec<(u64, f64)>> = vec![Vec::new(); model::SCALING_FAMILIES.len()];
    let mut obs: Vec<model::OverlayObs> = ns.iter().map(|_| model::OverlayObs::default()).collect();
    for (i, n) in ns.iter().enumerate() {
        scaling_count(run, *n, &mut points, &mut obs[i]).await;
    }
    // The DEDICATED index-order pair at the STEP-1 rows value — INDEPENDENT
    // of the sweep: even a total sweep failure (all ns failing at the load)
    // never skips this pair, and a failure of one side never skips the
    // other.
    indexed::scaling_env_pair(run, rows, &mut points).await;
    print_scaling_summaries(ns, &points, &obs);
}
