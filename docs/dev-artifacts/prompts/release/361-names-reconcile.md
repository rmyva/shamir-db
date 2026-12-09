# 361 - reserved and portable database names reconciled with the landed import stage (tasks #2033)

Strategy: one rush executor, own worktree and branch `names-2208`, created from the current master. The orchestrator has started `git merge --no-commit portable-db-names` in the worktree: the working tree holds the merge with CONFLICT MARKERS in the conflicted files (find them with `git status` and by searching for the markers; read-only git is fine). `portable-db-names` already contains `reserved-db-names` (the first 29 commits are the reserved-name work, three more commits add portable names). Resolve the conflicts by editing the files; the orchestrator completes the merge commit, gates and pushes.

## Why

Reserved database names (users, server_meta, cache, counters, audit, case-insensitive) must be refused at creation, rename and restore time, otherwise a repository is placed inside the system store directory (backup copies it, restore rejects it). Since the branch was written, master landed the stricter logical import: stage cleanup is bound to its target by an ownership sidecar and publication refuses to replace an existing target. The old branch edits the empty-target handling and publication in the same file, so the textual conflicts are a SEMANTIC conflict: keep both intended contracts.

## What to deliver

1. Resolve every conflict so that BOTH contracts hold: the landed import behaviour (target-owned stages, no-replace publication, see `crates/server/shamir-server/src/boot/config/diagnostics/logical/logical_import/stage/dir.rs` around lines 95 to 155 and 203 to 239 on master) is preserved exactly, and the reserved-name admission of the branch (`crates/engine/shamir-db/src/shamir_db/shamir_db/catalog/reserved_db_names.rs` around lines 78 to 155 on the branch) still refuses the names at every entrance it covered. Do NOT restore the old rename or publication code of the branch where master changed it.
2. Remove from this merge the redundant APFS fixture edit of `crates/shamir-sync` `manifest_tests.rs` (`v2_verify_refuses_non_utf8_disk_name` Linux-only gating): it lands separately from the branch `macos-non-utf8-name`; keep master's version of that file unchanged.
3. Make the two Windows and macOS sensitive fixtures robust: the case-alias fixture must reach ROUTE PREPARATION, not an earlier WAL-path or canonical-path refusal (`server_launcher/tests/backup/default_main_restore_tests.rs` around lines 134 to 199); the legacy-name control must not require Windows to create a device pathname and must distinguish catalogue load from new-name admission (`shamir-db` `catalogue/rename_walk_tests.rs` around lines 310 to 316 and 398 to 413). Fix only what is demonstrably wrong; report anything uncertain.
4. Check that every caller of `spawn_for_test` and similar test helpers still matches its definition on this tree (a clean merge is not evidence), and that no file of the merged tree exceeds 1000 lines or folder 7 entries (`crates/server/shamir-server/src/engine/db_handler/handler/core.rs` is at 999 lines on master: do not add to it).

## Acceptance (observable in CI)

Source-integrity and layout pass; the reserved-name and portable-name tests, the import tests and the restore tests of the touched crates pass on Linux and Windows; no test of master is lost or weakened.

## Report (at most twelve lines)

The conflicted files and how each was resolved, what you removed from the merge, the fixtures changed, entry and line counts of touched folders and files, what cannot be verified without CI.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
