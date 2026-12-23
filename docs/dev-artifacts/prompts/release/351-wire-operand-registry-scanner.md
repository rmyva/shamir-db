# 351 - operand slot registry, scanner and completeness oracle (task #2062)

Strategy: one rush executor, own worktree and branch `wire-operands-2209`, based on `wire-dict-2-integ` (tip 95550f7d1). The orchestrator gates, commits, pushes to the fork and reads CI.

## Why

The numeric wire form needs to know, for every value slot that can hold an operand, whether it is a literal slot (marker-shaped data is data) or an executable slot (marker-shaped data is grammar). Today there is no registry of those slots and no test that proves every reachable dynamic edge is classified. This lane builds the test-side inventory ONLY. Runtime conversion (`QT/ops/write/types.rs`, planner and operand boundaries, SDK diversion) is a later round and is NOT in this lane: do not edit `QueryValue`, do not redo #2128.

QT below means `crates/query/shamir-query-types/src/`.

## What to deliver

1. A focused test module under `QT/wire/tests/wire_dictionary/scan/` (read the existing `wire_dictionary_scan_tests.rs` around lines 46 to 66 first) holding a separate test-side table of operand slots, wired through the folder manifest (`mod.rs` re-exports only). It READS the snapshot and the runtime recognizers; it does not edit them and does not edit the shared snapshot or ledger shards (publishing a classification is a later round).
2. Tests that prove: (a) table completeness: every reachable dynamic edge of the admitted type graph appears in the table with a class (literal slot or executable slot); (b) stale-entry negative: a table row naming an edge that no longer exists fails; (c) unclassified-edge negative: a synthetic unclassified edge fails; (d) marker-shaped data in a literal slot is preserved, the same shape in an executable slot is treated per grammar (use the existing recognizers as the oracle, do not reimplement them).
3. Bring back, as a written finding in the report and as a failing-by-design ignored-free test comment ONLY if it is a real mismatch, the five-versus-six SDK eligibility mismatch you will find between the runtime registry and the SDK eligibility list; it is resolved in the runtime registry round, not here.
4. Layout: at most 1000 lines per file, at most 7 direct entries per folder (count untracked files; the scan folder may be close to the limit: if it is, add a subfolder), one primary item per file, no inline test module, no new `#[allow]`, no visibility widening.

## Not in scope

Any production file, any change to the snapshot, ledger shards, `QueryValue`, planner or SDK code, the TS package, HTTP and server code.

## Acceptance (observable in CI)

`shamir-query-types` lib tests pass on Linux and Windows including the new module; rust-guard `modules` and `structure` pass (every new file reachable, no inline test module); layout passes.

## Report (at most ten lines)

The table (rows by class), the edges found, the SDK five-versus-six finding with file and line, line and entry counts, what cannot be verified without CI.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
