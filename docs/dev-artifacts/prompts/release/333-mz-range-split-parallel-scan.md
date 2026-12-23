# 333 - MZ-2 RANGE-SPLIT-PARALLEL-SCAN (task #2200): contiguous key-range chunks and an order-preserving parallel full scan

Strategy: one rush executor, own worktree and branch `mz-scan-2200`, based on `master` (ffceb826a). The orchestrator gates, commits, pushes to the fork and reads CI. Task #2202 (parallel index backfill) will reuse your splitter, so keep it a small, documented, crate-internal API.

## Why (lesson from Materialize, "Parallelizing MySQL snapshots")

Parallel reads of a key-ordered store must split the CLUSTERED key into contiguous, non-overlapping ranges, one range scan per worker: each storage block is then read once and the block cache is not thrashed. Hash partitioning makes every worker touch every block (they measured about 16x more reads). Range sizes are only estimated, so they over-split into many small chunks and hand them out from a shared queue; for ordered output the chunks are concatenated in key order, no merge needed.

## Facts to build on (verify them)

1. `Store::iter_range_stream(start, end, batch_size)` and `iter_stream` (`crates/storage/shamir-storage/src/core/types.rs` about lines 449-520; README in the same crate) give ascending range scans.
2. `RecordId` (`crates/foundation/shamir-types/src/types/ids/record_id.rs`) is 16 bytes, the first 8 are a big-endian relative timestamp, so record keys are time-ordered; user-supplied string ids may not be.
3. Tables enumerate rows through `TableManager` streams (`list_stream`, the snapshot scan used by the scale bench; find them under `crates/engine/shamir-engine-table/src/table_manager/`).

## What to build

1. Range estimate: the cheapest honest estimate of how many rows or bytes a key range holds, from what the storage layer already exposes (read the store implementations and the LSM backend's API for approximate sizes or key bounds; never a full count). If nothing usable exists, use the first and last key of the table plus interpolation on the timestamp prefix, and say so.
2. Splitter: turns a table's key space into at least `4 * workers` contiguous, non-overlapping half-open chunks covering it completely (first chunk unbounded below, last unbounded above), deterministic for the same input; chunks are handed out from a shared queue.
3. Parallel full scan: runs the chunks with bounded concurrency (tokio tasks; CPU-bound decoding on `spawn_blocking` if the existing scan does so) and yields rows EXACTLY like the serial scan: same rows, same order, same snapshot (all chunks read the same snapshot/version the serial scan would read; read how the snapshot scan pins it). Wire it into the full-scan read path only where that is provably equivalent, behind a row-estimate threshold (small tables stay serial), and a concurrency limit from the existing tunables mechanism if one fits (read `shamir-tunables`; do not add a new config file).
4. Tests: equivalence with the serial scan on empty, one-row, uniform, heavily skewed (all rows in one time instant; string ids) tables; chunk coverage (no gap, no overlap, exact boundaries, including keys equal to a boundary); writes committed DURING the scan are invisible (snapshot); cancellation of the consumer stops the workers; deterministic splitting. No timing assertions.
5. Read every new and edited file once more after your last edit for the compile and clippy classes a compiler reports one at a time.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (red ones named), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
