# 191 — FLAKE Windows `a_real_failed_launch_after_the_stores_open_reports_real_cleanup`: the relaunch after a rollback finds the stores locked (task #2139)

Strategy: ONE rush executor session `flake-win-rollback-relaunch-1` on branch `flake-win-rollback-relaunch` (worktree `flake-win-rollback-relaunch`), base = `origin/master` at `ffceb826a`. Sibling lanes in other worktrees, do not touch their scopes: the import lanes (`logical_import/**`, `logical_dump/**`), a scale-measurement lane (`crates/engine/shamir-engine/benches/**`, `perf-gate.yml`), a TypeScript codec lane (`crates/client/shamir-client-ts/**`, `shamir-query-types`), documentation.

## Observed symptom (CI log, Windows lib job of a fork run)

`shamir-server engine::server::server_launcher::launch::rollback_cleanup_tests::a_real_failed_launch_after_the_stores_open_reports_real_cleanup` failed after 9.0 s at `crates/server/shamir-server/src/engine/server/server_launcher/tests/shutdown/rollback_cleanup_tests.rs` line 345 with `the relaunch must take the stores back: the rollback released them: ShamirDbInit("Storage backend error: FjallError: Locked")`. The same job passed when it was re-run without any code change, and the test is green in the other recent runs of the same base. So the relaunch opened the stores while a handle of the rolled-back launch still held the keyspace lock.

## What to do (the repository rule: a flake is fixed in the same change, never parked)

1. Establish the MECHANISM by reading code, not by guessing: what releases the keyspace lock on Windows after the launcher's rollback (graceful shutdown order, the store-release barrier, join of the Fjall background threads and of the launcher's own tasks, `shutdown owner` work of task #2034 which is already on `origin/master`), and which handle can outlive the rollback for a moment. Compare with the already fixed sibling flake (branch `flake-win-logical-import-locked`: the harness retries the exact `Locked` payload; read why that was acceptable there) and with the rule "never raise a timeout to paper over a hang".
2. If the production rollback returns BEFORE the stores are really released (the test asserts exactly that guarantee), fix the PRODUCT so the rollback waits for the release with a bounded, named wait that fails loudly, and keep the test's assertion. Only if the guarantee under test is truly "released eventually on Windows", a bounded retry on the exact `Locked` payload in the test harness is acceptable, with the reason in a short comment.
3. Failure-only diagnostics (mandatory for every flaky test): adopt `shamir-test-diag` `FlakeGuard` in this test (timeline marks of the rollback and relaunch stages, state notes, bounded log capture), and register the test in `docs/dev-artifacts/design/flake-failure-logs.md`, following the entries already there. The evidence prints only when the test fails; no assertion and no timing budget changes.
4. Evidence is produced in CI by the orchestrator through the repository's `flake-loop.yml` (read its inputs: you may extend nothing in it beyond what the sibling branch did); say in the report exactly which test filter and package the loop should run.

## Out of scope, do NOT touch

Other tests, other flakes, the import and export drivers, the CI selector, versions and dependencies.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per source file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Comments in code are as short as possible. No machine path, drive letter, user name or temp folder in any repository file.

## Gates after your LAST edit, each with its real exit code, in this order

`cd <WORKTREE> && ` then `cargo fmt -p shamir-server` (write; check the rc: a file that does not parse is silently skipped) and ONE `cargo clippy -p shamir-server --all-targets -j 1 -- -D warnings`, `python -I scripts/ci/check_layout.py`, `python -I <ORCH>/vis_widen_base.py <WORKTREE> origin/master`. An exit code from before the last edit is not a result. `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository.

## Report (twelve lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result. Anything you believe needs a build or a test run: say so here, do not run it.
