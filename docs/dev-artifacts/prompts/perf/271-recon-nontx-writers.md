# 271 - RECON for task #2141: which internal flows write through the non-transactional table path (report only)

Strategy: ONE read-only rush executor in its own worktree and branch `recon-2141c`, based on `origin/master`. Other lanes run in parallel in other worktrees (fuzz lanes: tests only). Write ONLY the report file named below; change no other file.

## Why

Task #2141 measured that the MVCC overlay-winner merge at stream open is quadratic in the number m of overlay winners (`crates/storage/shamir-tx/src/mvcc_store/history/version_entry.rs`, `flush_group`, `TMap::shift_remove` is O(N) per removal). The real client path (a transactional batch through the batch executor with the WAL and the background drainer calling `gc_overlay_to`) keeps the overlay near 1000 entries, so a normal client does not see the quadratic term (measured: hot scan 15-32 ms at 20k-40k rows through the batch loaders). The measurement harness first used the direct non-transactional `TableManager::create` path, where the overlay grows without bound and a hot full scan took 4.9/21.7/93.9/420 s at 50k/100k/200k/400k rows (exponent 2.14). A fix that makes the merge linear is ready on the branch `overlay-merge-linear` (shamir-tx only); whether it matters for 0.1.0 depends on which production flows can reach the unbounded case. That is what this report decides.

## Question

Which flows of the product write rows through the direct non-transactional table path (or any path that does NOT go through the batch executor's implicit or explicit transaction and the drainer's `gc_overlay_to`), so that the overlay can grow with the number of rows written between two drains or two restarts?

Enumerate at least: the logical import (the import stack lives on the branch `import-dirsync`, read it with the read-only commands `git show import-dirsync:<path>`, `git diff origin/master...import-dirsync --stat`, `git log`), restore of an online backup, replication apply on a replica, the system tables (users, audit, counters, server_meta), schema migrations and index backfills (the writes they perform), the WASM host calls `db_insert` and friends and the shamir language procedures, the embedded `shamir-db` public API (every public write method), the server request handlers for `insert`, `update`, `delete`, `upsert` outside a batch, and the shell. For each flow give: the entry point (file and line), the exact call that reaches the storage write, whether a transaction wraps it, whether the drainer's `gc_overlay_to` runs for that table during the flow, a bound on the overlay size (rows per flow in the worst realistic case: a 1 GiB logical import, a 1M-row restore), and a verdict: BOUNDED, UNBOUNDED-BUT-DRAINED-AT-END (state when), or UNBOUNDED (state the consequence for a following full scan or CREATE INDEX).

Separate what you READ in the code (cite file and line) from what you INFER, label each.

## Deliverable

ONE new file `docs/dev-artifacts/reports/2026-12-06-2141-nontx-writers.md`: a table of flows (flow, entry, write call, tx wrapper, drain, bound, verdict), then the paragraph "what this means for 0.1.0" (does any shipped flow hit the unbounded case; if yes which, how likely in a 1M-row deployment; recommendation for `overlay-merge-linear` and for the limits document), then the open questions that need a measurement. At most 250 lines.

## Out of scope, do NOT touch

Every other file, production code, tests, workflows, dependencies, versions. No build, no test, no cargo command is needed in this lane.

## Time bound

One run.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per source file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Comments in code are as short as possible. No machine path, drive letter, user name or temp folder in any repository file.

## Gates after your LAST edit, each with its real exit code

`cd <WORKTREE> && python -I scripts/ci/check_layout.py` (it reads only Git-listed files: say which new files it could not see and count the entries of every folder you added a file to). No cargo command is needed in this lane. An exit code from before the last edit is not a result.

## Report (twelve lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result. Anything you believe needs a build or a test run: say so here, do not run it.
