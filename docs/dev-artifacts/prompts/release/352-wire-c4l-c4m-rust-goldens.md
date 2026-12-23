# 352 - Rust goldens for C4l and C4m: batch responses, migration requests, TxExecute, DeliverMode::Call (task #2030)

Strategy: one rush executor, own worktree and branch `wire-goldens-2209`, based on `wire-dict-2-integ` (tip 95550f7d1). The orchestrator gates, commits, pushes to the fork and reads CI.

## Why

The TS codec rounds C4l and C4m need exact Rust byte oracles first. Some exist, some do not: `Execute` has a full golden; the cited `TxExecute` sample checks only a prefix and a round trip, not the exact body bytes; `DeliverMode::Call` is explicitly unpinned in its oracle (`write_ops/deliver_mode_tests.rs` around lines 128 to 130); the adjacent-tagged migration request chain (`SchemaMigrationOp`, `Submission`, `ApplyRequest`, `PlanRequest`, `AdminOp`) needs a populated plan golden, not a plan with an empty submissions list (a populated Apply golden already exists, `admin_side/schema_migration_admin_op_tests.rs` around lines 174 to 222). These are REQUEST DTOs, not the step 7 migration replies, even where `protocol/{apply,plan}.rs` holds both.

QT below means `crates/query/shamir-query-types/src/`; the oracle tree is `QT/wire/codec/tests/derive/converted/`.

## What to deliver

1. Extend the EXISTING converted oracle files (do not create a parallel oracle): `roots_side/response_tests.rs` (complete `BatchResponse`, `batch` and `tx_batch` bytes), `admin_side/schema_migration*_tests.rs` (populated plan and apply, nested coverage), `roots_side/request_tests.rs` around lines 169 to 177 and 385 to 426 (exact `TxExecute` body bytes, full `Execute` already exists), and `write_ops/deliver_mode_tests.rs` (pin `DeliverMode::Call`).
2. Each golden is checked against the REAL Rust encoder for both the named and the numeric form, covers nesting (nested batches, ForEach and SubBatch, flattened-entry holes, string aliases) and has typed rejects for malformed input. No `#[ignore]`, no loosened assertion.
3. Do not touch the shared vectors `wire/tests/wire_dictionary/vectors/{numeric_vectors.json,vector_tests.rs}`, the TS package, the step 7 reply declarations, or any production file. If a golden cannot be pinned because production code is wrong, say so in the report with file and line and leave the test out.
4. Layout: at most 1000 lines per file (several oracle files are large: check `wc -l` before editing, split into a new sibling file wired by the manifest when needed), at most 7 direct entries per folder (count untracked files), one primary item per file, no inline test module, no new `#[allow]`, no visibility widening.

## Acceptance (observable in CI)

`shamir-query-types` lib tests pass on Linux and Windows with the new goldens; the goldens fail if a byte of the encoder changes; rust-guard and layout pass.

## Report (at most twelve lines)

Goldens added per file with the byte length of each, which forms are covered named and numeric, the production defects found if any, line and entry counts, what cannot be verified without CI.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
