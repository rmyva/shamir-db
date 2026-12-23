# 191 — FLAKE-WIN-SHUTDOWN (task #2076): two shamir-server lib tests hang or time out on Windows

Strategy: one rush executor session on branch `flake-win-shutdown-hang`, forked from `origin/master`. READ the code and the logs first; change code only when one credible mechanism explains the evidence. No other session touches `shamir-server` production code in this branch. The SCRAM branches that surfaced it do not touch `shamir-server` production code (only one test file), so this is a defect of master, observed on a slow Windows runner.

## Evidence (two CI runs of the same branch; Windows lib job, `cargo test -p shamir-server --lib`, nextest)

1. Run A: `engine::server::server_launcher::tests::backup::backup_alert_failure_tests::live_alert_failure_streak_tracks_and_resets_on_the_real_metrics_route` panicked at `backup_alert_failure_tests.rs:29` with `live alert-failure acceptance timed out: Elapsed(())` after 140 s. Ubuntu and macOS of the same run passed. On an earlier Windows run of a sibling branch the same test was already `SLOW [> 60s]` and passed.
2. Run B: `engine::server::server_launcher::tests::shutdown::shutdown_deadline_tests::zero_budget_release::zero_budget_store_release_reports_unknown_without_claiming_a_probe_ran` ran to the nextest kill at 600 s (`TIMEOUT [600.273s]`). Its `FlakeGuard` watchdog FIRED at +300 s and printed: timeline `+37.121s launched on the paused clock`, `+37.121s blocking pool occupied`, nothing after it; the log ring ends with `shutdown stage stage="token_gc"` at +37.122 s (`crates/server/shamir-server/src/engine/server/server_handle/core.rs:459`) and no later record in 563 s. In the same run six other `server_launcher` tests were `SLOW [> 60s]` (the launch of one real server took 37 s on that runner: the log ring shows seconds between consecutive fjall keyspace creations, a very slow file system), total job time 1072 s against 576 s for the same job on the sibling branch.
3. The test builds a current-thread runtime with `start_paused(true)` and `max_blocking_threads(1)`, occupies the one blocking thread on purpose, advances the virtual clock only after the shutdown task has minted its deadlines, and expects the zero-budget branch of the shutdown to report `unknown`.

## What to do

1. Find the mechanism. Read `server_handle/core.rs` (`shutdown_with_budget`, the `token_gc` stage and the join it performs), the two tests, `shamir-test-diag` (`FlakeGuard`, `with_watchdog`) and `docs/dev-artifacts/design/flake-failure-logs.md`. Questions to answer with `file:line`: what does the `token_gc` stage wait for; can that wait need the (occupied, capped at 1) blocking pool or a real-time event that never arrives on a paused clock; what makes the outcome depend on runner speed (a launch that takes 37 s of real time while the clock is paused is a clue); why the first test (acceptance timeout 140 s) is sensitive to the same slowness. Previous work on the same stage: commits `a129fa76d` (bound the token GC join of the public shutdown, #2009) and the task #2014 (gc task state); the unlanded branch `shutdown-owner` (tip `898e27f20`) exists for the shutdown owner work: read it with `git show` to avoid a conflict, do not depend on it.
2. Fix it deterministically (in the test fixture or in production code, whichever owns the defect). Never raise a timeout to paper over it, never add a sleep. The zero-budget test must still pin the same behaviour (unknown verdict without claiming a probe ran) and must not depend on how fast the runner is.
3. Instrumentation (repository rule): each of the two tests carries failure-only diagnostics (`FlakeGuard` marks of what the code already did, a watchdog before the runner kill, no secrets) and has an entry in `docs/dev-artifacts/design/flake-failure-logs.md`. The second test already has a watchdog; add marks at the shutdown stages it waits for (state, never assertions or budgets), and instrument the first test if it is not. A green run prints nothing new.
4. If the proof needs repeated runs, say so and describe the CI loop job you need (the orchestrator dispatches it); do not loop locally.

## Hard constraints

- At most 7 entries per folder, at most 1000 lines per file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening.
- Surgical change: nothing unrelated is touched, no comment rewrites outside the task.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/...` tree breaks the workspace for cargo).

The cargo FIFO is shared by all parallel sessions of the orchestrator: a command can wait 20 to 40 minutes for its turn. A wait without output is the queue, not a hang. Run each gate ONCE after your last edit and wait for its real exit code (`echo "rc=$?"` in the SAME call, nothing piped).

## Gates after your LAST edit, each with its real exit code, in this order

`cd <WORKTREE> && ` then `cargo fmt -p shamir-server` (write) and ONE `cargo clippy -p shamir-server --all-targets -j 1 -- -D warnings`, `python -I scripts/ci/check_layout.py` (it reads only Git-listed files: the orchestrator stages everything before its own run), `python -I <ORCH>/vis_widen_base.py <WORKTREE> origin/master`. `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository. The orchestration directory also holds the two CI logs named above as `scp3b_r5_cargo_test_lib__windows_latest_.clean.log` (run A, the alert test) and `scp3b_r6_cargo_test_lib__windows_latest_.clean.log` (run B, the hang); read them there with their absolute paths from the launch message.

## Report (twelve lines at most)

The mechanism with `file:line` evidence (observed vs inferred), what changed and why it removes the dependence on runner speed, the gate outputs, the entries added to the flake register, the CI loop you need (if any), what you could not establish.
