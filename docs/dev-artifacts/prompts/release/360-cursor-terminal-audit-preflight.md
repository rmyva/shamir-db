# 360 - cursor-terminal-audit preflight repair (task #2035)

Strategy: one rush executor, own worktree and branch `cursor-repair-2208`, based on the ready branch `cursor-terminal-audit` (5 commits over master, merges cleanly). The orchestrator gates, commits, pushes to the fork and reads CI.

## Why

The research review of the landing queue found that the branch is NOT ready to queue as checked out: the test file `cursor_removal_tests.rs` (server crate, `src/engine/db_handler/repo_admin/activity/tests/cancellation/`) contains an inline `#[cfg(test)]` module at about line 466 in a file that ends at about line 996. The repository rule (rust-guard `structure`, enforced on every PR) forbids inline `#[cfg(test)]` modules and the layout rule limits a file to 1000 lines; the combined tree must also stay within the 7-entries-per-folder limit. A PR with this layout fails `source-integrity`.

## What to deliver

1. Read the file and the whole branch diff versus master (`git diff origin/master...HEAD --stat` and per file; read-only git is fine). Move the inline test module out into its own file next to its siblings, wired through the folder's manifest (`mod.rs` re-exports only) with the correct `#[path]` handling if the parent is path-loaded, so that every test keeps its name and body. Keep each file at most 1000 lines (leave a margin, the neighbouring server handler files are at their limits) and every folder at most 7 direct entries (count untracked new files).
2. Then check the WHOLE branch diff against the other rust-guard `structure` rules and the layout rules, fix what you find in the files of this branch only: no logic in `mod.rs`, no inline `#[cfg(test)]` module, no local `use`, no impl outside the allowed owners, no new `#[allow]`, no visibility widening of an existing item. Report each finding with file and line even if it was already fine.
3. The test seam file `handler/test_seams.rs` is shared with another branch (small-oracles-decisions); do not rewrite it, only make the minimal edit your task needs.
4. Do not change behaviour or assertions of any test. If a test looks wrong, say so in the report and leave it.

## Acceptance (observable in the PR's CI)

`source-integrity` (rust-guard modules, structure, conservation), the layout check and the server lib tests pass; the test names are unchanged (test discovery shows no lost test).

## Report (at most ten lines)

Files changed and created, the entry count of every touched folder, the line count of every touched file, the findings of step 2, and what cannot be verified without CI.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
