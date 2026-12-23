# 473 - macOS builds of the package check only before a release, not on every pull request (task #2274, owner decision 2026-12-14)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Worktree and branch `ci-mac-release-only-2210` from `master` (`e63880b3e`).

## Why

GitHub gives this project few macOS runners: the cold `build (aarch64-apple-darwin)` leg of the workflow `package check` (`.github/workflows/package-artifacts.yml`, job `build`, matrix `include` of ubuntu / macos / windows) runs for hours on every pull request and blocks landing (`orch` landing requires every check run of the head to be complete). The owner decided: macOS runs happen BEFORE a release, not now.

## Do

1. Read `.github/workflows/package-artifacts.yml` and `.github/workflows/release.yml` in full, and every script and test that reads either of them (search `scripts/ci/` and `.rust-guard/` for `package-artifacts`, `aarch64-apple-darwin`, `macos`; the CI `matrix self-check` job runs `scripts/ci` python tests and a selection assertion, so a structural expectation about this workflow may exist).
2. On the `pull_request` event the `build` matrix must NOT contain the `aarch64-apple-darwin` leg (linux and windows stay). For `workflow_call` (the release / rehearsal path that reuses this workflow) and for `workflow_dispatch`, all three legs stay. Implement it with a matrix built from an expression on `github.event_name` (a JSON `include` list chosen by event) or with `matrix.exclude` plus a documented condition, whichever the repository's workflow style and actionlint-style validity allow; keep the existing YAML style, pinned action SHAs and comments untouched.
3. Every job that consumes the build matrix (`linux-notice`, `docker`, `package-check` and any job named like `transfer validated Linux notice`, `Docker image notice and health smoke`, `pull request packaging proof`) must still work on a pull request with TWO archives (read each `needs:`, each artifact download pattern and every place that enumerates the expected targets or archives, including any script under `packaging/` they call) and keep validating THREE on the release path. If one of them hard-codes the macOS archive, make the expectation conditional on the same event, never delete a check from the release path.
4. A short comment above the matrix states the rule and the owner decision date (one or two lines, no machine paths).
5. Docs: if a repository document describes this workflow's PR behavior (search `docs/` and the CI section of `CLAUDE.md` is NOT yours to edit; `docs/` only), update that sentence; add one line to the release checklist document that mentions the package check (find it by search; if none exists, report that instead of creating a file) saying the macOS leg must be run before a release (dispatch of this workflow with the release path, or the release rehearsal).
6. Allowed local checks only: `python -I scripts/ci/check_layout.py`, reading, a throwaway `python -I` script that parses the workflow YAML if `yaml` is available in the standard library of this machine (it is not; do a careful manual read instead). NO build, NO test, NO npm, NO cargo.

## Report (at most ten lines)

The exact change (file and the expression used), how each dependent job behaves on a pull request and on the release path, anything that reads the workflow structure and what you checked, `check_layout.py` exit code, what only CI can decide (the matrix self-check and the PR run of this very change are the proof).

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
