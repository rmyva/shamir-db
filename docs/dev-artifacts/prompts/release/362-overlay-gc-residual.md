# 362 - overlay GC residual on top of the range-split scan (task #2200 follow-up)

Strategy: one rush executor, own worktree and branch `overlay-gc-resid-2208`, based on `batch-c-2200` (PR 681, the range-split parallel scan and the 1M harness, which will be master first). The orchestrator gates, commits, pushes to the fork and reads CI.

## Why

The old branches `overlay-merge-linear` (three commits) and `overlay-gc-linear` (four commits, it CONTAINS the merge branch) were written before #681. #681 already replaces the quadratic overlay merge independently and CHANGES the output order (key-ordered ascending), so the old merge oracle that requires the old reverse-tail order and batch boundaries must NOT land. What is still missing on master after #681 is only the garbage-collection part: the linear GC of the versioned overlay and its tests.

## What to deliver

1. Find the GC-only delta: `git diff overlay-merge-linear..overlay-gc-linear` and the files it touches (the versioned overlay file in `crates/storage/shamir-tx/src/` and `crates/storage/shamir-tx/src/version/tests/overlay_gc_linear_tests.rs`). Read-only git is fine. Apply that delta by editing files on this tree so that it works with the history and overlay code of #681 (the merge code of #681 stays as it is: do not bring the old overlay merge or its oracle).
2. If the old GC tests assert the old tail order or old batch boundaries, rewrite those assertions for the NEW ascending contract (see the new ordering tests in #681: `crates/storage/shamir-tx/src/mvcc_store/tests/overlay_tests/range_stream_tests.rs` around lines 296 to 399 and `mvcc_store/history/version_entry.rs` around lines 40 to 78). Keep the coverage, change only what the contract changed.
3. The 100k-version cut test must report and assert the removed count, the retained boundary and keep its elapsed-phase evidence in a form that distinguishes a timeout from an incorrect cut (two different findings).
4. Layout: at most 1000 lines per file, at most 7 entries per folder (count untracked files), one primary item per `.rs` file, no inline `#[cfg(test)]` module, no new `#[allow]`, no visibility widening.

## Acceptance (observable in CI)

The `shamir-tx` lib tests pass on Linux and Windows, including the GC tests; the #681 tests are unchanged and green; no old merge code or oracle appears in the diff against #681.

## Report (at most ten lines)

The delta you applied (files), the assertions you rewrote and why, line and entry counts, what cannot be verified without CI.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
