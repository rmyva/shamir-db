# 348 - SHAPE-STATS-SNAPSHOT-CONSISTENCY (task #2103), decision (c): document shape statistics as best-effort

Strategy: one rush executor, own worktree and branch `shape-stats-doc-2103`, stacked on `shape-stats-tracked` (task #2102, same file). The orchestrator gates and commits. DOCUMENTATION AND DOC COMMENTS ONLY: no behavior change, no wire change, no new field, no change of the retry count.

## Why

Confirmed review finding: after `SNAPSHOT_GUARD_ATTEMPTS` (64) failed guard acquisitions `acquire_bounded` returns `None`; `snapshot_with` still copies the rows and then reads `other` (`shape_registry.rs` around lines 165-178), and a trim between those two reads (around lines 218-221) can move an already copied row into `other`, so a row may be counted twice. The client sees only `truncated`. Research (2026-12-08, report `docs/dev-artifacts/reports/2026-12-08-research-open-questions.md` on branch `research-open-2204`, item 9) decided: document shape statistics as best-effort and do not promise an atomic snapshot.

## What to deliver

1. In the Rust docs of `snapshot_with` / the shape statistics page type and its `tracked` and `truncated` fields: state that under concurrent insert pressure the page is best-effort, that a row can be counted both in a listed row and in the `(other)` bucket, and what `truncated` does and does not tell a client.
2. In the user guide (search `docs/guide-docs/` for the shape statistics / `ListShapeStats` section; if the Russian and English guides both exist, change both consistently) add the same statement in one short paragraph.
3. Do not touch tests unless an existing test asserts doc text.

## Constraints

* CI-only verification, NO cargo command in this lane.
* Keep comments terse (repository rule).

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
