# 388 - fuzz batch: red follower pull-body test, event version above the leader head (task #2158)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `fz-sync-2210`, based on `fuzz-batch-2210`. The orchestrator gates, commits and pushes. Nothing may be built or tested.

## The CI result (fork PR 314, job `cargo test lib (ubuntu-latest)`)

The test `sync::replication::follower_loop::tests::hostile_input::pull_body_tests::event_version_above_the_reported_head_is_refused` in `crates/server/shamir-sync/src/sync/replication/follower_loop/tests/hostile_input/pull_body_tests.rs` (task #2158, written on 2026-12-07) fails against current master at line 393: `the bookmark moved to 101, above the leader head 1`. A Pull body whose event carries version 101 while the reported leader head is 1 was applied and moved the follower bookmark to 101. All other tests of that file pass.

The branch cannot land red.

## What to do

Read the test and the follower pull path in `crates/server/shamir-sync/src/sync/replication/follower_loop/` (pull body decode, the event/page apply step, how the leader head is reported and checked), and the replication contract in the design docs under `docs/dev-artifacts/design/` if the head/version relation is stated there. Decide with evidence from the source:

- **Real defect with a clear, minimal fix** (the protocol states that no event version of a page exceeds the head reported in the same page; the follower must refuse such a body with a typed error and must not advance the bookmark): fix the production check at the narrowest layer that owns it, keep the oracle. The fix must not reject any legitimate page (re-read how the head and the event versions are produced on the leader side before you add a bound; if the head can legitimately lag the page, say so and do the next option).
- **Deliberate behavior** (the head is advisory and the follower trusts event versions): rewrite the oracle into a characterization test pinning the CURRENT behavior with a short comment naming why, keep the case, and put the finding in the report for the owner as a trust-boundary note.

## Constraints

No dependency or version change, no visibility widening, no `#[allow]`, no wire-format change. `CLAUDE.md` rules: tests in `tests/` folders, terse comments, at most 1000 lines per file, at most 7 direct entries per folder. Re-read every changed file at the end for the class of error CI cannot show early (imports, privacy, unused items).

## Report (at most ten lines)

Production fix (what, why safe) or characterization (why), the finding text for the owner, exact files touched, crate to gate (`shamir-sync`).

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
