# 385 - MZ-3 parallel logical dump and import: port the finished lane state onto current master (task #2201)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `mz-dump-2210`, based on `origin/master`. The orchestrator gates (fmt, clippy, layout), commits and pushes. Nothing may be built or tested (no cargo test/build/run, no npm).

## What exists

The branch `mz-dump-2201` (read-only for you; use `git log`, `git show`, `git diff` to read it) ends with a WIP commit `wip(server): parallel logical dump and import, lane state before the port to master (task #2201)` (the diff of that single commit is the implementation: 10 modified and 5 new files in `shamir-server`). Its original brief is the commit `8382b642f` (`docs/dev-artifacts/prompts/release/334-mz-parallel-logical-dump.md` on that branch). The executor's own summary of the change:

- Export: bounded chunk-sort workers and a progressive merge keep the canonical key order, byte identity with the serial output and duplicate-key rejection. The source cursor stays serial because its order is explicitly non-canonical (`logical_export/reader.rs`).
- Import: a fixed four-worker pool across repositories, preserving each repository's load order; tail commits are included in the reported count.
- Added red regressions: chunk run-ahead and output retention, merge ordering and cross-chunk duplicates, export byte identity and row completeness, cancellation worker joining, import order/duplicate checks, round trip, failure cleanup.
- NOT implemented there: parallel key-range reads or parallel loading inside one repository.

Files of the WIP commit: `logical_dump/{driver,sorting}.rs`, `logical_dump/tests/{mod,parallel_tests}.rs`, `logical_import/{driver,mod}.rs`, `logical_import/load/{mod,stage_load,parallel,record}.rs`, `logical_import/load/tests/{batch_admission_tests,mod,parallel_tests}.rs`, `tests/admin/logical_dump/{mod,parallel_import_tests}.rs` (all under `crates/server/shamir-server/`, the first group under `src/boot/config/diagnostics/logical/`).

The lane branch is based on a master of 2026-11-26. Current master has the landed logical-import hardening (stage scope per target, no-replace publication, duplicate-key refusal, import-speed stack, the 1 GiB budget tests) in the same files, so a plain apply of the WIP diff conflicts or silently reverts master's work.

## What to do

1. Read the WIP commit diff and the CURRENT master versions of every touched file (`git show origin/master:<path>`); read `git log origin/master -- <dir>` for the logical import/export directories to learn what landed.
2. Port by MEANING onto master: keep every master behavior (stage scope, no-replace publish, duplicate refusal, the speed work, byte-identical dump output, existing error types, cancellation and cleanup semantics) and add the parallelism on top. Where the WIP replaced code that master has since changed, redo the change against master's version, not the old one.
3. Carry the new tests over (extend or move them into the structure master uses: topic files in `tests/` folders with a manifest `mod.rs`). Add nothing speculative; do not weaken an assertion. A test that no longer fits master is adapted, never dropped silently: report it.
4. Keep the serial path reachable (small inputs, one repository) exactly as master behaves, so the byte identity with the serial output holds by construction; say in the report how.
5. Do not touch the budget tests' numbers; do not change `Cargo.toml` of any crate.

## Constraints

No dependency or version change, no visibility widening, no `#[allow]`, `CLAUDE.md` rules: one file = one primary export, no logic in `mod.rs`, no inline `#[cfg(test)]` modules, imports at the top, terse comments, JSON literals in tests multi-line. At most 1000 lines per source file, at most 7 direct entries per folder (count untracked files). Re-read every changed file at the end for the class of error CI cannot show you early: module paths, imports, privacy, `cfg(test)` gating, unused items, missing `mod` lines, async/await across `.await` with guards.

## Report (at most twelve lines)

What was ported and how it interacts with master's landed import/export code; where each test went; what is not parallel; the crate for the orchestrator to gate (`shamir-server`); anything uncertain.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
