# 194 - CRASH-AND-ISOLATION-EVIDENCE step 2A: a real process kill under write, acknowledged writes survive (task #2133, part A)

Strategy: ONE rush executor session `crash-kill-acked-1` on branch `crash-kill-acked` (worktree `crash-kill-acked`), base = `origin/master` at `ffceb826a`. Tests only, in the crate `shamir-server`. Sibling lanes in other worktrees, do not touch their scopes: an isolation-schedule lane (`crates/engine/shamir-engine/src/tx/tests/**`), an index-build recon lane, a scale-measurement lane, an oracle lane (`crates/query/shamir-query-types/**`).

## Goal and why

The 0.1.0 release promises that an acknowledged write is not lost after a crash. The reconciliation of step 1 found this claim PARTIAL: the Unix-only seed tests kill a real server process but check horizons and convergence, never the exact row values that were acknowledged before the kill, never the difference between an acknowledged write and one that was still in flight, and only with the default durability. You build the missing evidence.

The documentation the evidence is judged against (read it first, quote the exact words in your report): `docs/guide-docs/guide/02-durability.md` (the opening note and section 1: `buffered` acknowledges after the local WAL write and survives a process crash (`kill -9`), `synced` acknowledges after a coalesced WAL fsync; in-memory and hybrid WAL have no persistence; after a clean shutdown the acknowledged writes are flushed) and `docs/guide-docs/guide/00-quickstart.md` around lines 124-128, which CONTRADICT the guide (on `kill -9` the acknowledged writes of a window up to about 500 ms may be lost). The two statements are not reconciled anywhere: your test must pin the real behaviour of the code, and the report must say which statement the test confirms.

## What to build

1. A new integration test module for `shamir-server`, Unix only like the seed tests (`#[cfg(unix)]`, mounted the same way as `tests/seed_recovery_e2e`; read `crates/server/shamir-server/tests/repl/main.rs`, `tests/seed_recovery_e2e/harness/` (`child.rs`, `wire.rs`, `ops.rs`) and `scenarios/a_crash_reseed.rs` first and REUSE the harness: no copy of the child-process or wire code). Put it where the 7-entry rule allows (a new sibling folder of `seed_recovery_e2e` with its own `mod.rs` manifest is fine).
2. The scenario, per durability mode the product really offers (find the list in the code: `buffered`, `synced`, and any other mode the write path accepts; state the list and the source line): start the server process with a fresh data directory; write a deterministic series of rows through the real wire client and AWAIT the acknowledgement of each (record the exact value of each acknowledged row); then start a final burst of writes whose acknowledgements you deliberately do NOT await (keep their exact values too: the "in flight" set); hard-kill the process with SIGKILL at that moment; restart the server on the same data directory; read every row back. Assert, separately: (a) every acknowledged row is present with the exact acknowledged value (for the modes whose documented promise is survival of `kill -9`); (b) each in-flight row is either absent or present with its exact value, never partial, duplicated or corrupted (a transaction that spans two tables is all or nothing); (c) no row exists that was never written; (d) the server starts without a recovery error. If the code or the guide says a mode may lose its acknowledged tail on `kill -9`, assert the weaker documented property (prefix consistency: what survives is a prefix of the acknowledged order) and print the number of lost rows; do not invent a stronger promise.
3. Repeat the kill-restart cycle on the SAME data directory, accumulating rows: the default is 5 cycles per mode (small and deterministic: the test must finish within about a minute per mode on a CI runner); an environment variable `SHAMIR_CRASH_CYCLES` raises the cycle count for a soak run (read at test start; absent or unparsable means the default). Vary the kill point deterministically per cycle (for example the number of unacknowledged writes in the burst), not by random numbers.
4. If a mode fails in a way that shows a PRODUCT bug (an acknowledged row lost where the guide promises survival), do not weaken the assertion: report it first with the exact mismatch printed by the test, and keep the test (it will be red in CI, which is the finding). If the failure is a test-harness defect (a timing assumption, a port clash), fix the test.
5. Failure-only diagnostics: adopt `shamir-test-diag` `FlakeGuard` in the new test (timeline marks per cycle: acked count, killed, restarted, verified; state notes). Register the test in `docs/dev-artifacts/design/flake-failure-logs.md` only if the repository rule for new multi-process tests requires it (read the entries there; say what you decided).
6. Do NOT add a new workflow file: a workflow that does not exist on the default branch cannot be dispatched. The test runs in the regular integration job of `shamir-server`. Change no workflow; say in the report how a soak count could be passed in a manual dispatch.

## Acceptance (observed in CI, never run locally)

`cargo clippy -p shamir-server --all-targets -- -D warnings`, formatting and layout pass; the module compiles on Unix targets and is absent (cfg) on Windows; every wait in the test is bounded and named (no unbounded loop, no raised global timeout).

## Out of scope, do NOT touch

Production code, the seed tests' behaviour, CI workflows and the selector, versions and dependencies, other crates. If the test needs a seam that does not exist, report what is missing instead of widening visibility.

## Report additions

FIRST LINE: whether any worker ran a build or a test (it must not). Then: the durability mode list with source lines; the exact acknowledgement point per mode; the assertions per mode; which of the two contradicting statements the test encodes; files created and the direct-entry count of every folder you added a file to; what you could not decide from code.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per source file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Comments in code are as short as possible. No machine path, drive letter, user name or temp folder in any repository file.

## Gates after your LAST edit, each with its real exit code, in this order

`cd <WORKTREE> && ` then `cargo fmt -p shamir-server` (write; check the rc: a file that does not parse is silently skipped) and ONE `cargo clippy -p shamir-server --all-targets -j 1 -- -D warnings`, `python -I scripts/ci/check_layout.py`, `python -I <ORCH>/vis_widen_base.py <WORKTREE> ffceb826a`. An exit code from before the last edit is not a result. `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository.

## Report (twelve lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result. Anything you believe needs a build or a test run: say so here, do not run it.
