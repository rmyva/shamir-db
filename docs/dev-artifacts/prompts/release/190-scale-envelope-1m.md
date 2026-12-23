# 190 — SCALE-ENVELOPE-1M: a measured 1-million-row envelope instead of an extrapolation (task #2134)

Strategy: ONE rush executor session `scale-envelope-1m-1` on branch `scale-envelope-1m` (worktree `scale-envelope-1m`), base = `origin/master` at `ffceb826a`. Sibling lanes in other worktrees, do not touch their scopes: the logical import lanes (`logical_import/**`, `budget_tests.rs`), a documentation lane (`docs/guide-docs/**`: the section "Scale and performance envelope" of `KNOWN_LIMITATIONS.md` is edited by the ORCHESTRATOR after the measurement, not by you), a TypeScript codec lane (`crates/client/shamir-client-ts/**`, `shamir-query-types`).

## Goal and why

`docs/guide-docs/KNOWN_LIMITATIONS.md` section 11 states that benchmarks in the repository go up to 100k rows per table, that `CREATE INDEX` on the unique / sorted / FTS / functional / vector families blocks all writers for the whole backfill (about 150 ms at 5k rows, about 140-160 s at 100k rows, from `f78_writer_latency`, "superlinear, so 1M rows extrapolates to hours"), and that FTS and functional indexes are rebuilt from data on every table open, that is on every restart (O(rows x indexes)). These are extrapolations. A first public release needs measured numbers at 1M rows, so that an operator can size a node and the owner can decide whether each behaviour is fixed or accepted as a stated limit. You build the measurement; the orchestrator runs it in CI and records the numbers.

## What to build

A measurement that runs ONLY in CI on manual dispatch (never on a pull request, never in the per-PR matrix, never locally), on Linux, with a hard job timeout, printing machine-readable phase lines in the style of the existing `LOGICAL_DUMP_PHASE` lines of `crates/server/shamir-server/tests/admin/logical_dump/budget_tests.rs` (a test gated by an environment variable that returns early with a printed note when the variable is absent; do not add `#[ignore]`). Phases, each with elapsed time and the process peak resident memory sampled the way the repository already does it (`shamir-bench-utils` `peak_mem`; read it first):
1. Load N rows (default 1,000,000, overridable by an environment variable so a small smoke run of the same code, for example 20,000 rows, can validate the harness first) into one table with a realistic row shape (several scalar fields, one text field for FTS, one field a functional index can use). Rows per second.
2. Close and reopen the database and the table with an FTS index and a functional index present: time to the table being usable (the "rebuilt on every restart" claim).
3. `CREATE INDEX` per family on the loaded table: regular/hash (online), unique, sorted, FTS, functional, and the vector family only if a realistic dimension fits the runner's memory (state the dimension you chose; skip with a printed reason otherwise). For each family: total build time AND the longest write stall seen by a concurrent writer task that issues single-row writes in a loop during the build (the "blocks all writers" claim); reuse the approach of `crates/engine/shamir-engine/benches/durability/f78_writer_latency.rs`.
4. Peak memory after each phase and at the end.
Choose the crate and folder where this fits the repository's layout and test organisation rules (read the existing benches and the tests of `shamir-engine` / `shamir-db` first); no new dependency, no version change. If a phase cannot complete within a bounded time, the harness records the elapsed time at the bound and a clear `phase=... status=timeout` line instead of hanging.

How CI runs it: a new workflow file cannot be dispatched before it exists on the default branch, so extend an EXISTING manually-dispatched workflow instead (read `.github/workflows/perf-gate.yml` and `hot-path-ab.yml`; `perf-gate.yml` is the operator-run performance gate): add a dispatch input that selects the scale job, the row count input, a `timeout-minutes` that fits one runner job (at most 330), `ubuntu-latest` only, and make sure nothing in the existing jobs or in the merge gate changes behaviour for the existing triggers. Keep the change small and say in the report exactly which lines of the workflow you added.

## Acceptance (observed in CI, never run locally)

1. The harness exists, is gated off by default, compiles under `cargo clippy -p <crate> --all-targets -- -D warnings`, and a smoke run with a small row count exercises every phase (the orchestrator dispatches it).
2. The workflow change is dispatch-only and does not affect any existing trigger.
3. The report lists the phase line format, the environment variables and the exact `gh workflow run` command (workflow file name, ref, inputs) that runs the 1M-row measurement and the smoke measurement.
4. No change to production code. If measuring needs a seam that does not exist (for example a way to read the writer stall), use what the test code can already reach and report what is missing instead of widening visibility.

## Out of scope, do NOT touch

Production code, `KNOWN_LIMITATIONS.md` and every other document, `CHANGELOG.md`, versions and dependencies, the per-PR CI matrix and selector, the other jobs of the workflow you extend.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per source file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Comments in code are as short as possible. No machine path, drive letter, user name or temp folder in any repository file.

## Gates after your LAST edit, each with its real exit code, in this order

`cd <WORKTREE> && ` then `cargo fmt -p shamir-engine` (write; check the rc: a file that does not parse is silently skipped) and ONE `cargo clippy -p shamir-engine --all-targets -j 1 -- -D warnings`, `python -I scripts/ci/check_layout.py`, `python -I <ORCH>/vis_widen_base.py <WORKTREE> origin/master`. An exit code from before the last edit is not a result. `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository.

## Report (twelve lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result. Anything you believe needs a build or a test run: say so here, do not run it.
