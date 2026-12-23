# 196 - SCALE-ENVELOPE-1M step 3: a scaling mode that separates the two hypotheses of the index-build recon (tasks #2134 and #2141)

Strategy: CONTINUATION of the one rush executor session `scale-envelope-1m-1` on branch `scale-envelope-1m` (worktree `scale-envelope-1m`), after step 2 (mode `indexed`). Sibling lanes in other worktrees, do not touch their scopes: a crash-kill test lane (`crates/server/shamir-server/tests/**`), an isolation-schedule lane (`crates/engine/shamir-engine/src/tx/tests/**`), an oracle lane (`crates/query/shamir-query-types/**`), documentation.

## Why

The recon of task #2141 (`docs/dev-artifacts/reports/2026-12-06-index-build-superlinear.md` on the branch `compat-limits-doc`, not readable from your tree: the paragraph below is what you need) did NOT establish why `CREATE INDEX` is superlinear (at least 650x slower for 50x more rows; at 1,000,000 rows no family finished in 30 minutes). It ranks two hypotheses:
- H-A: the MVCC overlay-winner merge in the streaming read path (`snapshot_stream` / `current_stream` / `list_stream`, `crates/storage/shamir-tx/src/mvcc_store/history/version_entry.rs` around `flush_group`, `TMap::shift_remove` is O(N) per removal) is O(m^2) in the number of pending overlay winners m at scan open. If true, ANY full enumeration of a freshly loaded table is superlinear, independent of index work and of the concurrent writer, and it should shrink once the overlay has drained.
- H-B: the sorted and index2 (FTS, functional, vector) backfills commit once per row. Linear by construction, so it cannot by itself explain the superlinearity.
The writer interaction is unlikely (a paced writer adds at most 2,000 rows) but there is no switch to turn the writer off.

## What to build (test and bench code only, no production change)

1. A mode `SHAMIR_SCALE_ENVELOPE_MODE=scaling` (extend the strict parser of step 2; `all` and `indexed` unchanged). Row counts come from a new variable `SHAMIR_SCALE_ENVELOPE_SCALING_ROWS`, a comma-separated list, default `50000,100000,200000,400000`; invalid or empty means a printed `SCALE_ERROR` and a nonzero exit before any phase runs.
2. For EACH row count n, on a FRESH fixture (the same loader and row shape as the other modes), run these phases, each printed as the usual `SCALE_PHASE` line with `phase=scaling_<name>:<n>` and the usual fields:
   - `scaling_load:<n>`: the load (rows per second).
   - `scaling_scan_hot:<n>`: IMMEDIATELY after the load returns, enumerate EVERY row through the public streaming read API the index backfills use (batches of 1000; the same call family: find which public or test-reachable call the engine uses for `list_stream` / `snapshot_stream` and use it; if only the table-level read API is reachable, use it and say so), counting rows and bytes; time it.
   - `scaling_quiesce:<n>`: wait until the write path has drained (use the public seam that the reopen phase already uses for the journal writer and any public drain or flush wait you can find; bounded; say exactly what you waited for), report the time.
   - `scaling_scan_cold:<n>`: the same full enumeration again after the quiesce; time it.
   - `scaling_create_index_regular:<n>` and `scaling_create_index_sorted:<n>`: ONE `CREATE INDEX` each (regular online, then sorted) on the same fixture WITHOUT any concurrent writer (no writer task at all), the DDL time only. Each with the existing per-phase bound.
   Stop a row count's remaining phases after a timeout or error (`status=skipped reason=prior_phase_failed`) and continue with the next row count.
3. After the last row count print ONE summary line `SCALE_SUMMARY mode=scaling` per phase family with the measured times as `n:ms` pairs and the fitted exponent between the first and the last successful point (`ln(t_last/t_first) / ln(n_last/n_first)`, two decimals, `unavailable` if fewer than two points). The orchestrator reads the exponent from this line.
4. Keep every file under 1000 lines and the folder `benches/scale_envelope/` within the 7-entry limit (count first; split into a subfolder module if needed); update the `main.rs` module doc comment (modes, new phases, variables). No change to production code, to the workflow (the `scale_mode` input added in step 2 is a choice list: add `scaling` to it and a `scale_scaling_rows` input that is passed as `SHAMIR_SCALE_ENVELOPE_SCALING_ROWS`; nothing else in the workflow).

## Acceptance (observed in CI, never run locally)

`cargo clippy -p shamir-engine --all-targets -- -D warnings`, formatting and layout pass; modes `all` and `indexed` behave as before; the report lists the exact dispatch commands, for example `gh workflow run perf-gate.yml --ref scale-envelope-1m -f job=scale-envelope -f scale_mode=scaling -f scale_scaling_rows=20000,40000` as the smoke and the default list as the measurement.

## Out of scope, do NOT touch

Production code, documents, `CHANGELOG.md`, versions and dependencies, the per-PR CI matrix and selector, the other jobs of the workflow.

## Time bound

One run. Start editing as soon as you have re-read `main.rs`, `fixture.rs` and `build.rs`; write the report as soon as the gates are in.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per source file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Comments in code are as short as possible. No machine path, drive letter, user name or temp folder in any repository file.

## Gates after your LAST edit, each with its real exit code, in this order

`cd <WORKTREE> && ` then `cargo fmt -p shamir-engine` (write; check the rc: a file that does not parse is silently skipped) and ONE `cargo clippy -p shamir-engine --all-targets -j 1 -- -D warnings`, `python -I scripts/ci/check_layout.py`, `python -I <ORCH>/vis_widen_base.py <WORKTREE> 077283e4b`. An exit code from before the last edit is not a result. `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository.

## Report (twelve lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result. Anything you believe needs a build or a test run: say so here, do not run it.
