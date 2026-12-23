# 373 - wire dictionary closure for `InsertOp.on_conflict` (master #2196) (task #2061, type closure)

Strategy: one rush executor, own worktree and branch `wire-onconflict-2210`, based on `wire-integ-2210` AFTER the TS codec lane (`wire-c4k-2209`) is merged into it (the orchestrator starts you then: the generated TS tables and the vectors file are shared with that lane). The orchestrator gates, commits and pushes. Nothing may be built, tested or run.

## Why

Master landed `InsertOp.on_conflict` (key 4, type `InsertConflict`, with the action type `ConflictAction`) in #2196. The integration branch's dictionary does not know them. CI of the integration PR says so: `snapshot_is_complete_no_silent_new_wire_type`: "new wire type ConflictAction reachable from the fixed roots [DbRequest, DbResponse] but missing from wire-dictionary.json". Until both types are declared, closed in the snapshot and ledger, covered by numeric vectors and mirrored by the TS tables, the integration branch cannot pass its own completeness gates.

## What to deliver

1. Declare `InsertConflict` and `ConflictAction` the way the neighbouring write-op types are declared (find how `InsertOp`, `DeliverMode` and the other already closed enums/structs carry their wire derive/adapter and declaration order; use the SAME mechanism, no new one). `InsertOp.on_conflict` takes declaration key 4 as master's field order defines it; do not renumber anything existing (append-only).
2. Update what the completeness machinery demands, by source and by its own regeneration rules, not by hand where a generator exists: `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json` (snapshot), the ledger shards and hooks under `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/`, the scanner/operand registry rows if a `QueryValue`-carrying slot appears in the new types (`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/scan/`).
3. Numeric vectors (`.../wire_dictionary/vectors/numeric_vectors.json` and `vector_tests.rs`): add exact-byte vectors for `InsertOp` with `on_conflict` for EVERY `ConflictAction` variant and the select form of #2196 (accepted) plus typed refusals (unknown action id, wrong slot, truncated). Bytes come from the real Rust encoder in the oracle test, never typed by hand.
3b. TS mirror: regenerate the generated tables through the existing generators (`ids/generate-ids.ts`, `ids/generate-nested.ts`) by editing their SEEDS (`c4k-seeds.ts`/`nested-seeds.ts`), never the `*.gen.ts` outputs by hand; extend the independent mirror and exact-count tests the way the previous rounds did; the TS codec must encode and decode the new field byte-exactly against the vectors above. Keep every file at most 1000 lines (generated files are exempt).
4. NOT in scope: any dependency or version, new crate, `#[allow]`, visibility widening, the engine/server behaviour of `on_conflict` (landed), other pending dictionary families.
5. Layout: at most 1000 lines per source file, at most 7 direct entries per folder (count untracked files), one primary item per file, no inline test modules.

## Acceptance (observable in CI)

`cargo clippy --all-targets -D warnings` and `cargo fmt --check` clean for `shamir-query-types`; its lib tests pass (the scan completeness, ledger and vector tests included); `ts unit` passes (drift, mirror and vector suites); layout and rust-guard pass; no test lost or weakened.

## Report (at most twelve lines)

The declared types and keys, every file regenerated or edited (seeds, snapshot, ledger, vectors), the vectors added, line and entry counts, what cannot be verified without CI.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
