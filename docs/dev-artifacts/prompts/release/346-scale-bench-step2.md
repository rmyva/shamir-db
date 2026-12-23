# 346 - SCALE-ENVELOPE-1M STEP 2 (tasks #2134 step 2, #2195): honest cold scans and the "index before load" scenario

Strategy: one rush executor, own worktree and branch `scale-step2-2195`, based on `scale-envelope-1m` (the 1M harness of step 1). The orchestrator gates, commits, and then runs the bench LOCALLY under a 20% CPU cap (owner decision 2026-12-08); you never run it.

Facts to verify: `crates/engine/shamir-engine/benches/scale_envelope/main.rs` about lines 815-841: after the reopen, `scan_all_rows` (points[6]) runs first and then `scan_snapshot_rows` (points[7], `scaling_scan_snapshot_cold`) on the SAME instance, so the second "cold" scan is warm.

Build:
1. Every scan labelled cold runs on its own freshly reopened instance (close, drop, reopen), so both APIs measure the first read after open. Keep the existing point names; if a label changes meaning, rename it and say so in the report.
2. Add the step-2 scenario: the same table with its secondary index created BEFORE the bulk load (versus after, as today), reporting load time, index build time where separate, and the reopen time (the restart at 1M rows, which includes any index rebuild at open). Reuse the harness's existing timing and reporting helpers; no new dependency.
3. The bench uses `bench_scale_tool::Harness` like every bench in the repository (never Criterion). Keep the row count configurable the same way step 1 does, default 1M.
4. Read the edited files once more for compile classes (moved values, unused imports, privacy) since nothing compiles locally.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
