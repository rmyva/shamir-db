# 349 - RESEARCH-MACOS-GATE (task #2126): should the required PR run include macOS?

Strategy: one rush `smart` run in the read-only research worktree `research-macos-gate-2126` (branch of `origin/master`). READ-ONLY: do not edit any repository file except the single report `docs/dev-artifacts/reports/2026-12-08-research-macos-gate.md`; do not build or run tests (CI only).

## Question

Finding of 2026-12-04 (#2126): the required upstream PR run (`merge gate (required)`) contains no macOS row; macOS is checked only in `workflow_dispatch` and the weekly schedule (server and e2e). Answer with ONE decision and the reason in at most eight lines, with file:line evidence from `.github/workflows/ci.yml`, `scripts/ci/matrix/` and `scripts/ci/gates/merge_gate_check.py`:

1. Is the gap a defect for release 0.1.0 (macOS arm64 is one of the three release platforms, see the 2026-12-08 research report `docs/dev-artifacts/reports/2026-12-08-research-open-questions.md` on branch `research-open-2204`, item 10)? What did macOS-only failures cost us so far (search the repository history and the checkpoints under `docs/checkpoints/` of the main checkout, read-only, for macOS-only red rows, for example the `cancelled` macOS cells of fork run 47116576126)?
2. Cheapest sufficient design: which macOS cells (lib tests of selected crates, integration, only `check_only`) belong in the required full tier and which stay weekly; the effect on the merge-gate decision script and its unit tests; runner minutes and queue time (hosted macOS runners are scarce); any step-limit risk.
3. A minimal, ordered change list for an executor (files and what each change is), or "do not change" with the compensating control (for example a mandatory dispatch run on the release candidate SHA).

State what you could not verify. Do not claim any CI result you did not read.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
