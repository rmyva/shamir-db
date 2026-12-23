# 192 - SCALE-ENVELOPE-1M step 2: an index-before-load mode and a restart measured at 1M rows (task #2134, step 2)

Strategy: CONTINUATION of the one rush executor session `scale-envelope-1m-1` on branch `scale-envelope-1m` (worktree `scale-envelope-1m`), base of this step = the branch head `878d7f56b` (itself on `origin/master` `ffceb826a`). Sibling lanes in other worktrees, do not touch their scopes: a Rust oracle lane (`crates/query/shamir-query-types/**`), a dependency-lockfile lane (`Cargo.lock`), documentation. Step 1 (the harness in `crates/engine/shamir-engine/benches/scale_envelope/`, the `perf-gate.yml` dispatch input `job=scale-envelope`) is done and was measured by the orchestrator in CI at 1,000,000 rows.

## What step 1 measured, and why step 2 exists

At 1,000,000 rows the load took about 43 s (process RSS 1.7-2.7 GB), and NO index build finished within the 30 minute phase bound, in any family (regular online, unique, sorted, FTS, functional, vector), against 1.0-2.8 s at 20,000 rows. Because every reopen configuration of step 1 first builds its index on the loaded table, the restart cost at 1M rows could not be measured at all. The owner needs two numbers that step 1 could not give: (a) what it costs to maintain each index family while the 1M rows are loaded when the index already exists (the operator's workaround is "create indexes before loading"); (b) how long a restart takes at 1M rows with each family present (FTS rescans the data store on open, vector rebuilds or loads a snapshot, functional is derived on demand).

## What to build

1. A mode switch `SHAMIR_SCALE_ENVELOPE_MODE` with values `all` (default, the current behaviour, byte-for-byte unchanged phase lines) and `indexed`. Parse it strictly: any other value is a printed `SCALE_ERROR` and a nonzero exit before any phase runs. The startup `SCALE_NOTE note=config` line prints the mode.
2. In mode `indexed` the harness skips the step-1 phases and, for each configuration in this order: `regular`, `unique`, `sorted`, `fts`, `functional`, `vector`, `all_families` (all six together), uses a FRESH fixture and runs:
   - `create_index_empty:<cfg>`: build the configuration's index(es) on the EMPTY table (should be fast; report time and the same record fields);
   - `load_indexed:<cfg>`: load N rows into the indexed table (same row shape and loader as step 1; rows per second, peak allocator bytes, peak RSS). At the phase bound the line is `status=timeout` and `rows` is the number of rows loaded so far if the loader can report it without a new seam in production code (otherwise `rows=0` and say so in `reason`); the fixture is then discarded;
   - `reopen_indexed:<cfg>`: the existing reopen logic (journal-writer termination through both public seams, drop, reopen, a real table read, the count equality `count_after == count_before`, every expected index `Ready` in the index2 registry). Report the time to the table being usable.
   The vector configuration keeps the step-1 memory cutoff (skipped above 4M rows, printed reason) and `all_families` then reports the other five families and the skip line. A failed or timed-out phase discards its fixture and the dependent phases of that configuration become `status=skipped reason=prior_phase_failed`; the other configurations still run.
3. Reuse, do not copy, the step-1 code: split the fixture module along its seams if needed (empty fixture creation, row loading) so that both modes share the loader; keep every file under 1000 lines and the folder `benches/scale_envelope/` at 7 entries at most (it has 6 now: at most ONE new file, or none if you can avoid it; count before you add).
4. Workflow: in `.github/workflows/perf-gate.yml` add ONE dispatch input `scale_mode` (choice `all` / `indexed`, default `all`) and pass it as `SHAMIR_SCALE_ENVELOPE_MODE` to the existing `scale-envelope` job only. Nothing else in the workflow changes, no existing trigger changes behaviour, the job timeout stays at most 330 minutes. State the exact added lines.
5. Update the module doc comment of `main.rs` (phases, the new mode, the new phase names and fields) so the doc matches the code.

## Acceptance (observed in CI, never run locally)

1. `cargo clippy -p shamir-engine --all-targets -- -D warnings` passes, formatting and layout pass.
2. In mode `all` nothing changes for the existing 1M and smoke commands.
3. The orchestrator will dispatch `gh workflow run perf-gate.yml --ref scale-envelope-1m -f job=scale-envelope -f scale_mode=indexed -f scale_rows=20000` as the smoke and then the 1M run; the report lists these exact commands, the new phase line names and the environment variables.
4. No production code change. If a number you need has no test-reachable seam, report what is missing instead of widening visibility.

## Out of scope, do NOT touch

Production code, any document (`KNOWN_LIMITATIONS.md` is edited by the orchestrator after the measurement), `CHANGELOG.md`, versions and dependencies, the other jobs of the workflow, the CI selector and per-PR matrix.

## Time bound

This step is one run. Start editing as soon as you have read `main.rs`, `fixture.rs` and `reopen.rs` (reading for more than a quarter of the run before the first edit is the failure mode of earlier rounds); write the report as soon as the gates are in.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per source file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Comments in code are as short as possible. No machine path, drive letter, user name or temp folder in any repository file.

## Gates after your LAST edit, each with its real exit code, in this order

`cd <WORKTREE> && ` then `cargo fmt -p shamir-engine` (write; check the rc: a file that does not parse is silently skipped) and ONE `cargo clippy -p shamir-engine --all-targets -j 1 -- -D warnings`, `python -I scripts/ci/check_layout.py`, `python -I <ORCH>/vis_widen_base.py <WORKTREE> 878d7f56b`. An exit code from before the last edit is not a result. `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository.

## Report (twelve lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result. Anything you believe needs a build or a test run: say so here, do not run it.
