# 186 — IMPORT-STAGE-SCOPE and IMPORT-NO-REPLACE (tasks #2119, #2120)

Strategy: ONE rush executor session `import-stage-scope-1` on branch `import-stage-scope` (worktree `import-stage-scope`), base = branch `import-dirsync` at `3baf20016` (stack `dump-1gib-measure` → `logical-import-speed` → `import-dirsync`). Sibling lanes running at the same time in OTHER worktrees, do not touch their scopes: `import-budget-600` (only the 1 GiB budget test constants and the design budget table), a CI-selector lane (`scripts/ci/matrix/**`), a docs lane (`docs/guide-docs/**`), a read-only reconciliation lane, and a one-line test fix in `shamir-sync`.

## Goal and why

An independent review of 2026-12-04 found two defects in the logical import. Both are present in `origin/master` and in this base.

1. **P1, release blocker. The cleanup of leftover staging directories is wider than the lock that protects one target.** The lock is per target (`<target>.import.lock`, `logical_import/stage/lock.rs`). `ImportStage::prepare` then calls `remove_stale(parent)` (`logical_import/stage/dir.rs`), which recursively deletes EVERY directory in the parent directory whose name merely starts with `.logical-import-`, without any owner check. Two legitimate imports into two sibling targets hold two different locks, so the second import deletes the working directory of the first; a foreign directory that happens to carry the prefix is deleted as well.
2. **P2. Publication does not honour "never replace an existing target".** The design (`docs/dev-artifacts/design/logical-dump.md` §4.2) requires an atomic publication that never replaces an existing target and a refusal where the platform cannot guarantee that. `StageDir::publish` calls a plain `fs::rename`. On Unix that replaces an empty directory that appeared after the target was prepared; the check in the retry branch cannot prevent it because the first call can already succeed. The logical EXPORT already owns the right primitive: `rename_no_replace` in `logical_dump/staging.rs` (separate unix, windows and fallback variants).

## Acceptance (observed in CI, never run locally)

1. The staging directory name is bound to its target. Cleanup removes only leftovers that belong to the target being imported, which the lock it holds proves. It never removes the directory of another target, nor any directory it cannot attribute to the current target. Tests on the REAL `prepare`: a live staging directory of a sibling target and a foreign directory with the same prefix both survive; a stale staging directory of the own target is removed; a second import into a sibling target does not disturb the first one's staging directory.
2. Publication is atomic and never replaces: it uses the platform's no-replace rename where it is guaranteed and refuses with a typed import error where it is not (the same discipline as the export). Reuse the export's primitive instead of writing a second one; if sharing needs it moved, the export keeps its behaviour and its tests unchanged. Tests on the real publish function: a destination that appears (even an empty directory) between preparation and publication is never replaced and the import reports the typed refusal.
3. Everything the import already guarantees stays: parent-directory sync order after the rename and the typed error when that sync fails (brief 185), retries of transient Windows sharing errors, cancellation, receipts, the imported database opens and verifies.
4. `docs/dev-artifacts/design/logical-dump.md` §4.2 states what is now implemented (name scope, ownership rule, no-replace discipline per platform): a surgical edit of that paragraph only.

## Out of scope, do NOT touch

`logical_import/load/**`, `preflight.rs`, name checks in `driver.rs`, import speed, receipts, anything under `logical_dump/` except what acceptance 2 needs for sharing the primitive, `shamir-db`, `shamir-sync`, the budget test file `tests/admin/logical_dump/budget_tests.rs` (sibling lane), specs and guides.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per source file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Comments in code are as short as possible. No machine path, drive letter, user name or temp folder in any repository file.

## Gates after your LAST edit, each with its real exit code, in this order

`cd <WORKTREE> && ` then `cargo fmt -p shamir-server` (write; check the rc: a file that does not parse is silently skipped) and ONE `cargo clippy -p shamir-server --all-targets -j 1 -- -D warnings`, `python -I scripts/ci/check_layout.py`, `python -I <ORCH>/vis_widen_base.py <WORKTREE> origin/master`. An exit code from before the last edit is not a result. `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository.

## Report (twelve lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result. Anything you believe needs a build or a test run: say so here, do not run it.
