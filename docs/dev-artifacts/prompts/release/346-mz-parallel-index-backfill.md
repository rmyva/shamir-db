# 346 - MZ-4 PARALLEL-INDEX-BACKFILL (task #2202): CREATE INDEX fills the index from key-range chunks in parallel

Strategy: one rush executor, own worktree and branch `mz-backfill-2202`, stacked on `mz-scan-2200` (task #2200: the key-range splitter `shamir-storage/src/core/range_split.rs`, the chunk queue and the order-preserving parallel snapshot scan, fast tier green in fork PR 303). The orchestrator gates, commits, pushes to the fork and reads CI. Do not touch `mz-scan-2200` files except to call them; if the splitter API needs a small addition, add it and say so.

## Why

`CREATE INDEX` on a large table scans the table once, serially: the 1M-row run measured 25.8 s for a regular index and 26.0 s for a sorted one (design note `docs/dev-artifacts/design/scale-envelope-1m-results.md` on the branch `scale-step2-2195`, read-only via `git show`). The scan is key-ordered and the storage layer reads each block once per contiguous range, so the build can be split into many small contiguous key ranges handed out from a shared queue to bounded workers (the lesson of Materialize, "Parallelizing MySQL snapshots": contiguous ranges, over-split, shared queue).

## What to build

Find the backfill path of the index build (`backfill_index2_backend` in `shamir-engine-table`, `table_manager_index_mgmt.rs`, and the online-build path that feeds it) and make it consume the MZ-2 chunks with bounded concurrency taken from the existing tunables mechanism. Small tables stay on the serial path (threshold from the row estimate, like MZ-2).

## Acceptance (observable)

1. The finished index is IDENTICAL to the serial build for regular, unique and sorted indexes: same postings, same order where order is observable, same final state flags (Ready, epoch). Prove it with equivalence tests on empty, one-row, uniform and skewed key spaces.
2. A UNIQUE index over a table with a duplicate value still fails the build with the same error as today, regardless of which chunk finds the duplicate and in which order the chunks finish; a failed build leaves no Ready index and cancels the remaining workers.
3. Writes committed while the build runs are still accounted exactly as today (`dirty_sets`, the in-flight build window); a test writes during a build that has more than one chunk and checks the final index against the table.
4. Dropping or cancelling the build stops the workers; no worker outlives the build (join before the state flips).
5. No change to persisted formats, wire formats or public signatures other than additive ones.

## Constraints

* CI-only verification. In this lane run NO cargo command at all; the orchestrator gates.
* Windows CI limit: the full-tier `cargo test lib (windows-latest)` has a 30 minute step and only about 8 minutes of headroom; fresh Fjall fixtures are about 15x slower on Windows. Keep every new test small (few rows per case, few cases; no mutation matrices over fresh stores), no test above about 10 s on Windows, no timing assertions.
* `std::sync::Mutex` only in the sanctioned DDL-guard categories of `CLAUDE.md`; no new lock on a per-record path.
* New logic in new files, tests under `tests/<topic>/` (layout rules below).

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
