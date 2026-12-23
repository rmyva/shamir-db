# 387 - fuzz batch: two red hostile-input tests of the replication receipt and bookmark decode (task #2153)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `fz-repo-2210`, based on `fuzz-batch-2210`. The orchestrator gates, commits and pushes. Nothing may be built or tested.

## The CI result (fork PR 314, job `cargo test lib (ubuntu-latest)`)

The tests of `crates/engine/shamir-engine-repo/src/meta/repl/tests/hostile_input/` (task #2153, written on 2026-12-07) fail against current master:

1. `receipt_hostile::declared_counts_above_policy_are_refused`, case `receipt:counts:events-over-policy`: assertion at `receipt_hostile.rs:192`: `event policy refusal allocated event element buffers before validation (receipt.rs:211,244)`, left 3, right 0 (the decoder allocated three event element buffers before it refused a declared event count above the policy). Input starts `53 44 42 32 01 ...` (magic `SDB2`), a declared count `0x1000` after three events.
2. `bookmark_hostile::single_byte_replacements_refuse_or_reproduce_seed`, case `bookmark:replace` at offset 25: `silently decoded to a DIFFERENT value` (a replaced byte of a well-formed bookmark record is accepted as another value).

The branch cannot land red.

## What to do

Read the two test files, the receipt and bookmark decoders in `crates/engine/shamir-engine-repo/src/meta/repl/` (`receipt.rs` around the lines the assertion names, and the bookmark codec), and the test support (`watchdog.rs`, allocation counting). Decide, with evidence from the source, for EACH test:

- **Real defect with a clear, minimal, format-preserving fix**: test 1 looks like one (allocate only after the declared counts are validated against the policy: a hostile record must not make the decoder allocate buffers proportional to unvalidated input). Fix the production decoder so the refusal happens BEFORE any element buffer is allocated, keep the oracle. The fix must not change what a valid record decodes to and must not touch the on-disk/wire format.
- **Deliberate behavior or an unsatisfiable oracle**: test 2 is likely this (a checksum-free fixed-layout record cannot detect a replaced byte of a well-formed value, so "refuse or reproduce the seed" cannot hold for every replacement). Then rewrite the oracle into a characterization test pinning the CURRENT behavior with a short comment naming why; keep the case and every other assertion (structurally invalid replacements must still be asserted as refused); put the finding into the report for the owner. Do not add checksums or change the format.

Do not start the bincode-to-postcard work (open owner decision): no format change.

## Constraints

No dependency or version change, no visibility widening, no `#[allow]`. `CLAUDE.md` rules: tests in `tests/` folders, terse comments, at most 1000 lines per file, at most 7 direct entries per folder. Re-read every changed file at the end for the class of error CI cannot show early (imports, privacy, unused items).

## Report (at most ten lines)

Per failing test: production fix (what, why safe) or characterization (why the old oracle was wrong), finding text for the owner, exact files touched, crate to gate (`shamir-engine-repo`).

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
