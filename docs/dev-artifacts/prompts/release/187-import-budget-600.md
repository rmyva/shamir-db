# 187 — DUMP-1GIB-BUDGET: the 1 GiB import must meet the promised 600 seconds (task #2047)

Strategy: ONE rush executor session `import-budget-600-1` on branch `import-budget-600` (worktree `import-budget-600`), base = branch `import-dirsync` at `3baf20016`. Sibling lanes in OTHER worktrees, do not touch: `import-stage-scope` (`logical_import/stage/**` and the import part of the design text §4.2), a CI-selector lane, a docs lane, a read-only reconciliation lane.

## Goal and why

The design promises that a 1 GiB logical dump imports within 600 seconds. The 1 GiB budget test (`crates/server/shamir-server/tests/admin/logical_dump/budget_tests.rs`, constants near lines 62-82) gives the IMPORT a 3000-second budget (`LARGE_BUDGET`) while 600 seconds apply only to export and verify (`LARGE_EXPORT_BUDGET`, `LARGE_VERIFY_BUDGET`). Measured on this speed work: about 124 / 175 / 292 seconds on Linux / macOS / Windows (brief 174 round 3 recorded 120 / 175 / 275). So a regression from 600 to 900 seconds would still pass: the test measures but does not protect the promise.

## Acceptance (observed in CI, never run locally)

1. The import phase of the 1 GiB test fails when it exceeds 600 seconds, like export and verify, with a message that names the phase and the budget. Per-phase timings stay printed.
2. Read the test and decide, with a reason stated in the report and in a short comment, whether any other constant in it (the build of the artifact set, `LARGE_BUILD_BUDGET`, or the outer wait around it) must stay different from 600 seconds: only waits that are NOT the promised import time may stay larger, and each must be named for what it bounds. State the margin of the slowest measured platform (Windows, about 292 of 600 seconds).
3. The test stays dispatch/schedule-only behind its existing gate (`SHAMIR_LOGICAL_DUMP_LARGE=1`); do not change how or when it runs, and do not touch production code.
4. If a design or guide table states the 3000-second import budget anywhere, correct it to what the test now enforces (a surgical edit; do not edit the import paragraph of `logical-dump.md` §4.2, which the sibling lane owns).

## Out of scope, do NOT touch

All production code, `logical_import/**`, other tests of the folder, the workflow files, the CI selector.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per source file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Comments in code are as short as possible. No machine path, drive letter, user name or temp folder in any repository file.

## Gates after your LAST edit, each with its real exit code, in this order

`cd <WORKTREE> && ` then `cargo fmt -p shamir-server` (write; check the rc: a file that does not parse is silently skipped) and ONE `cargo clippy -p shamir-server --all-targets -j 1 -- -D warnings`, `python -I scripts/ci/check_layout.py`, `python -I <ORCH>/vis_widen_base.py <WORKTREE> origin/master`. An exit code from before the last edit is not a result. `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository.

## Report (twelve lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result. Anything you believe needs a build or a test run: say so here, do not run it.
