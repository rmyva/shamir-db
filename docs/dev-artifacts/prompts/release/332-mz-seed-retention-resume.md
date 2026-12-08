# 332 - MZ-1 SEED-RETENTION-RESUME (task #2199): a replica seed must not die because the source journal moved on

Strategy: one rush executor, own worktree and branch `mz-seed-2199`, based on `master` (ffceb826a). The orchestrator gates, commits, pushes to the fork and reads CI.

## Why (lesson from Materialize, "Parallelizing MySQL snapshots")

A customer's serial initial snapshot ran 40 hours and then failed: by the time it finished, the source no longer retained the change log needed to continue from the snapshot point. For a replicated database the initial load time IS the disaster recovery time. Our seed has the matching failure code `seed_horizon_above_bookmark` (`crates/engine/shamir-db/src/shamir_db/execute/replication_seed/error.rs`). Nobody has checked whether a long seed can hit it in normal operation.

## What to establish (read code, then prove with tests)

1. Where the source decides which journal (WAL) history it still retains, and what moves that horizon (retention settings `SetRetention`, `crates/engine/shamir-db/src/shamir_db/execute/admin_db/admin_retention.rs`; journal and durability code under `crates/engine/shamir-engine-repo/src/journal/`; search for the horizon / truncation and for `HorizonAboveBookmark`).
2. Whether an in-flight seed (seed control and catalogue: `replication_seed/{control,port,status,catalogue}.rs`, the follower side in `crates/server/shamir-sync` and the seed stream descriptions) holds back that horizon on the source for its duration. Name the exact lines either way.
3. Whether an interrupted seed resumes, and at what granularity (whole repository again, per table, per chunk), and how many streams or workers a seed uses.

## What to build

1. Tests (in `tests/` folders, topic files, the 7-entry limit) that prove the CURRENT behaviour of points 2 and 3 through the real code paths: a seed that is slower than the retention window while new commits advance the horizon (drive the clock and the journal deterministically: read how existing retention and seed tests do it; no sleeps as synchronisation). If the seed fails with `seed_horizon_above_bookmark` although retention could have kept the needed history, that test is a RED ORACLE: name it `red_*`, give it the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`, and keep the expectation strict (the seed completes).
2. If the fix is narrow, implement it in this lane: an in-flight seed registers a retention hold on the source (the lowest bookmark it still needs), the horizon never passes an active hold, the hold is released on completion, abort and owner loss, and it has an upper age bound so a dead follower cannot pin the journal forever (read whether a similar bounded hold already exists for subscriptions or receipts and reuse it). Then the red oracle becomes an ordinary green test, plus tests for release on completion, release on abort, and expiry of a stale hold. If the fix is not narrow (needs a protocol or persistent format change), do NOT start it: write the design in the report instead.
3. A short report file `docs/dev-artifacts/reports/2026-12-08-seed-retention-resume.md`: findings for points 1 to 3 with file and line, what the tests prove, what was fixed, and a design note for resumable and parallel seeding by contiguous key ranges (record ids start with an 8-byte big-endian timestamp, `crates/foundation/shamir-types/src/types/ids/record_id.rs`; contiguous ranges, not hash partitions; many small chunks from a shared queue; a chunk is the unit of resume).
4. Read every new and edited file once more after your last edit for the compile and clippy classes a compiler reports one at a time.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (red ones named), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
