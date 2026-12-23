# 389 - fuzz tail: one global allocator per lib-test binary, crate `shamir-wal` (task #2214)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `fz-alloc-wal-2210`, based on `fuzz-tail-2210`. The orchestrator gates, commits and pushes. Nothing may be built or tested.

## The failure (gate, clippy on `shamir-wal` lib test)

`error: cannot define multiple global allocators`. A test binary may hold exactly ONE `#[global_allocator]`. Master already defines the crate's single counting allocator in `crates/storage/shamir-wal/src/entry/segment_meta/hostile_input/alloc.rs` (thread-local `ARMED`/`REQUESTED`, `pub(crate) fn armed_bytes<T>(body) -> (T, u64)`). The ported fuzz branch `fuzz-wal-2132` added a SECOND one inside `crates/storage/shamir-wal/src/tests/wal_segment/hostile_decoder_tests.rs` (line ~98, `#[global_allocator]`), written when it was the only one.

## What to do

1. Read both allocators and every use of the second one in `hostile_decoder_tests.rs` (and its sibling `hostile_replay_tests.rs` if it uses it).
2. Remove the second `#[global_allocator]` and its counting types from `hostile_decoder_tests.rs`; make those tests measure through the existing allocator's API. If the semantics differ (what is counted: requested bytes versus live bytes, number of allocations versus bytes, the largest single request), extend the existing allocator file with the extra measurement the tests need (additive only: existing callers and their assertions must behave exactly as before) and use it. Keep the oracle of every test (the same bound, the same input); never weaken an assertion; a bound whose measure changed must be re-derived and the derivation put in a short comment.
3. Update the doc comments of the touched files that claim "no other global allocator" so they stay true.

## Constraints

No dependency or version change, no visibility widening beyond `pub(crate)`/`pub(super)` needed inside the crate, no `#[allow]`. `CLAUDE.md` rules: tests in `tests/` folders, `mod.rs` manifests only, imports at the top, terse comments, at most 1000 lines per file, at most 7 direct entries per folder (count untracked files). Re-read every changed file at the end for the class of error CI cannot show early (imports, privacy, unused items).

## Report (at most eight lines)

What changed in the allocator and in the tests, how each measure maps, files touched, crate to gate (`shamir-wal`).

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
