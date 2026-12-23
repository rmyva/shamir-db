# 347 - INDEX-DIRECT-CREATE-SAME-NAME-RACE (task #2205): two concurrent direct `create_index` calls with one name

Strategy: one rush executor, own worktree and branch `index-samename-2205`, stacked on `batch-strict-b-2203` (contains `strict-index-2203`, fork PR 306, fast tier green). The orchestrator gates, commits, pushes to the fork and reads CI.

## Why (a review finding, NOT confirmed by a run)

The review of strict-index (task #2203, continuation 3) reports: the registration of an index definition replaces by name (`shamir-index`, `index_info.rs` around line 266), and `flip_to_ready` (`index_manager/create.rs` around line 631) flips to Ready whatever definition it finds under that name. If two direct `create_index` calls with the same name overlap, an older successful build may flip a NEWER, still incomplete definition to Ready, and queries then use an index that is not fully built. These line numbers come from a review and may be stale: read the code first.

## What to deliver

1. Decide from the code whether the interleaving is reachable (an in-flight guard such as `InFlightCreateSet`, a per-name lock, or an earlier duplicate-name check may already refuse the second call). If it is NOT reachable, say so with file:line evidence, change no production code, and add only a pinning test if one is cheap.
2. If it IS reachable: first a test named `red_*` (doc comment `RED ORACLE (suspected production defect, kept red on purpose)`) that provokes it deterministically (two builds interleaved at the point where the first is about to publish; use the existing test hooks or add a narrow test-only hook behind `cfg(test)` or the existing test-util feature), then the fix, then rename the oracle to a plain descriptive name (drop `red_` and the RED ORACLE line, keep the assertion). The publication must be bound to the build instance that completed (or same-name creates must be serialized); the loser gets an existing typed error, no new wire code unless unavoidable (then say why).
3. Check all three kinds (regular, unique, sorted) go through the fixed path; the sorted manager has its own flip path.

## Constraints

* No change to persisted formats or wire formats. No new lock on a per-record path; DDL-guard sets are sanctioned (`CLAUDE.md`, concurrency invariants, category 2); nothing held across `.await`.
* CI-only verification. In this lane run NO cargo command at all; the orchestrator gates.
* Windows CI step limit (30 minutes, about 8 minutes headroom; fresh Fjall fixtures about 15x slower): keep new tests few and small.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
