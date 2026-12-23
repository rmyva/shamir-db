# 353 - changes_since producer evidence for the typed reply carrier (task #2072)

Strategy: one rush executor, own worktree and branch `wire-changes-2209`, based on `wire-dict-2-integ` (tip 95550f7d1). The orchestrator gates, commits, pushes to the fork and reads CI.

## Why

Step 7 types ten reply DTOs; three of them are the `changes_since` family (`ChangesSinceResponse`, `ChangesSinceEvent`, `ChangesSinceRecordChange`, plus `ChangeOpKind` which is classified, not live). The numeric form must be built from the source `u64` values, not from the legacy `as i64` projection that today's reply uses, otherwise values above `i64::MAX` are corrupted. This lane prepares the evidence and the source-to-DTO mapping WITHOUT changing live reply emission and WITHOUT touching the shared carrier files.

## What to deliver

1. Read the producer path: `crates/query/shamir-query-types/src/admin/types/changes_since_response/` (the typed shape), engine `execute/admin_db/admin_retention.rs` (the producer), Rust client `receipts/client_ops.rs` and TS `core/receipts/changes-since.ts` (the readers). Write down in the report where the `as i64` projection happens (file and line).
2. Own and edit ONLY: `admin_retention.rs`, the `changes_since_response` family and its family-local tests. Add: (a) a source-to-DTO mapping function that takes the source `u64` values and fills the typed shape without the lossy projection; (b) boundary tests proving values above `i64::MAX` survive through the typed projection (also `u64::MAX`), Actor and op variants, and the bin versus array distinctions of the record payload; (c) a named control that the EXISTING reply bytes are byte-identical (the live reply is not switched in this lane).
3. Do NOT edit `query_record.rs`, engine `query/batch/{runner/result_size.rs,exec/exec_scope.rs}`, the ledger or the snapshot (`wire/tests/wire_dictionary/{ledger,snapshot}`), `repo_admin/execute.rs`, or any client. The mapping stays unused by the live path (a `pub(crate)` item used only by tests needs a `#[cfg(test)]` home or a real caller; do not add `#[allow(dead_code)]`: if that is the only way, stop and report).
4. Layout: at most 1000 lines per file, at most 7 direct entries per folder (count untracked files), one primary item per file, no inline test module, no new `#[allow]`, no visibility widening.

## Acceptance (observable in CI)

`shamir-query-types` and `shamir-engine` (or the crate that owns `admin_retention.rs`) lib tests pass on Linux and Windows; the named reply control is byte-identical; rust-guard and layout pass.

## Report (at most ten lines)

Where the lossy projection is, the mapping and its callers, tests by file, line and entry counts, anything that blocks pinning, what cannot be verified without CI.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
