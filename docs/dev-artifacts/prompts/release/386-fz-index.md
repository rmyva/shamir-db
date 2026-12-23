# 386 - fuzz batch: three red hostile-input tests of `IndexInfo::decode_bytes` (task #2157)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `fz-index-2210`, based on `fuzz-batch-2210`. The orchestrator gates, commits and pushes. Nothing may be built or tested.

## The CI result (fork PR 314, job `cargo test lib (ubuntu-latest)`)

The tests of `crates/index/shamir-index/src/base_index/meta/tests/decode_bytes_hostile_tests.rs` (task #2157, written on 2026-12-07, before the strict decoding of persisted index metadata landed in master) fail against current master:

1. `accepted_seed_roundtrip_canonical_and_trailing_bytes_finding`: panic `current trailing-byte behavior: Custom("Slice had bytes remaining after deserialization")` at line 107, worker panic case `trailing_bytes` (len 97, last byte 0xff).
2. `empty_and_proper_prefixes_refuse`: `prefix accepted (2 defs); case=proper_prefix offset=Some(88) len=88` at line 128 (a proper prefix of the 96-byte seed decodes to a 2-definition value).
3. `deterministic_replacements_and_random_mutations`: `accepted mutation changed definition; case=replacement offset=Some(16) byte=Some(0) len=96` at line 157 (the 8-byte `name_interned` of the first definition 0x0b became 0 and the record was accepted as a different value).

The test file declares two of its findings as "RED ORACLE (suspected production defect, kept red on purpose)". The branch cannot land red.

## What to do

Read the test file, `IndexInfo::decode_bytes` and the loader around it in `crates/index/shamir-index/src/base_index/meta/` (and the strict-decoding commits on master: `git log origin/master --oneline -- crates/index/shamir-index/src/base_index/meta`), then decide for EACH failing test, with evidence from the source:

- **Real defect with a clear, minimal, format-preserving fix** (the fix must not change what a VALID persisted record decodes to, must not touch the wire/on-disk format and must not drop a documented legacy tier): fix the production decoder and keep the oracle.
- **Deliberate behavior or an unsatisfiable oracle** (an accepted legacy tier; a checksum-free format cannot detect a replaced byte of a well-formed value, so "refuse or reproduce the seed" cannot hold for every replacement): rewrite the oracle into a characterization test that pins the CURRENT behavior with a short comment naming why, keep the case (never delete a case or weaken a remaining assertion silently) and put the finding in the report for the owner. Replacements that make the record structurally invalid must still be asserted as refused.

Do not start the bincode-to-postcard work (an open owner decision, `docs/dev-artifacts/design/bincode-to-postcard.md`): no format change.

## Constraints

No dependency or version change, no visibility widening, no `#[allow]`. `CLAUDE.md` rules: tests in `tests/` folders, JSON-style literals multi-line, terse comments, at most 1000 lines per file, at most 7 direct entries per folder. Re-read every changed file at the end for the class of error CI cannot show early (imports, privacy, unused items).

## Report (at most ten lines)

Per failing test: production fix (what, why safe) or characterization (why the old oracle was wrong), the finding text for the owner if any, exact files touched, crate to gate (`shamir-index`).

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
