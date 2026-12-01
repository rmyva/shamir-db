# 237 - FLAKE logical-import roundtrip on Windows: `retry_with_a_different_artifact_is_refused` fails with `FjallError: Locked` at the second export (task: flake fix, found by CI run of the wire-dict codec-thread branch)

Strategy: a NEW rush executor session on branch `flake-win-logical-import-locked` (base: `origin/master`). This is a TEST-HARNESS flake, unrelated to the wire dictionary work that happens in sibling worktrees: touch nothing outside the files named below.

## Observed (CI log, not reproduced locally and never to be)

The Windows integration job of `shamir-server` failed ONE test, and only on Windows: `admin::logical_import::roundtrip::retry_with_a_different_artifact_is_refused`, panicking at `crates/server/shamir-server/tests/admin/logical_import/roundtrip.rs:194` (the `.unwrap()` that follows the call `logical_dump::export(&root, &export_args("app", &other, false), CancellationToken::new())` that exports the SECOND artifact after the test reopened the source engine, wrote one more record, flushed it and dropped the engine) with `called Result::unwrap() on an Err value: seed repository: Storage backend error: FjallError: Locked`. The same test passed on Ubuntu and macOS in the same run and on Windows in earlier runs. The test body already carries a comment that one runtime drives the whole tail so that no competing runtime still holds the source's Fjall locks, which shows the class is known.

The repository already has the same class fixed elsewhere and registered: `docs/dev-artifacts/design/flake-failure-logs.md` (rows `token_ws_execute_writes_and_reads` and `synthetic_pending_bind_is_deferred_before_replay_and_next_effect`: a dropped engine's background handles still hold the fjall lock for a short while, the harness retries ONLY that one error for a bounded time, every other error fails at once), and the shared harness `crates/server/shamir-server/tests/admin/logical_import/common.rs` has `export_waiting_for_locks` for exactly this, whose doc says it matches the exact `Locked` text of the storage error. The failing call does not use it.

## What must be true afterwards (acceptance, observed in CI, never run locally)

Work the items in order and stop at the first one you cannot finish.

1. MECHANISM. From the code, trace and report (with file and line) which error value the failing call returns (`SeedError::Database(DbError::Storage(..))` or another path), what exact text its `Display` and its payload carry on this toolchain (the log shows `Storage backend error: FjallError: Locked`), and whether `export_waiting_for_locks` as written would even MATCH that text (its comparison is `message == "Locked"`): if the match string and the observed text disagree, that is a second defect of the helper and must be fixed in the same change, by matching the one exact observed Locked representation (not by matching any error text that merely contains the word).
2. THE FIX. Make every export or import call of the tests in `crates/server/shamir-server/tests/admin/logical_import/` that runs after an engine was dropped go through the bounded retry on that ONE error (search the folder for every raw `logical_dump::export` and `logical_import::import` call; convert the ones that follow a dropped engine, leave the others alone and say which). Keep the single-runtime discipline of the test. The retry budget stays the helper's existing budget; do not raise any timeout.
3. DIAGNOSTICS AND REGISTRY (repository rule: a test that failed in CI without a code change is registered and instrumented in the same change). Register the test as a new row in `docs/dev-artifacts/design/flake-failure-logs.md` in the same style as its neighbours, and adopt `shamir_test_diag::FlakeGuard` for it exactly as the neighbouring Locked-class fixes do (read how `token_ws_execute_writes_and_reads` and the function-family `init_waiting_for_locks` mark each retry): the guard marks each retry and notes only what the code already did; evidence is printed ONLY on failure. No secret, no assertion change, no timing budget change.

## What this round does NOT do

No production code change (everything here is under `tests/` plus the registry document); no change of any other test's assertions; no Cargo manifest, version or dependency change (if `shamir-test-diag` is not yet a dev-dependency of `shamir-server`, STOP and report it instead of editing the manifest); no visibility widening.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/...` tree breaks the workspace for cargo). Write no machine path, user name or drive letter into any repository file.

The cargo FIFO is shared by all parallel sessions of the orchestrator; a wait without output is the queue, not a hang. Use LOCAL CLIPPY as your type-check loop, as often as you need, ALWAYS from inside your worktree directory: `cargo clippy -p shamir-server --all-targets -j 1 -- -D warnings`, each time with its real exit code printed inside the same command (`; echo rc=$?`; a pipe to `tail` hides the code). Local clippy does NOT show code-generation-time errors (a recursion-limit E0275 appears only when the test target is built); CI is the compiler, so read the generated shape of every converted enum for that class of error yourself, and read each new test once for the E0382 and private-import class of error. Work the items strictly one after another and stop at the first one you cannot finish; write the report as soon as the gates are in.

## Gates after your LAST edit, each with its real exit code

`cargo fmt -p shamir-server` (check the rc; a file that does not parse is silently skipped), local clippy as above, the vis gate (`python -I <ORCH>/vis_widen_base.py <WORKTREE> HEAD`; `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository). `python -I scripts/ci/check_layout.py` reads only Git-listed files: the orchestrator stages everything before its own run; count the entries of every folder you added a file to yourself (7 at most) and say which new files layout could not see. Your own review of the round, if you run one, must be finished and its findings fixed BEFORE the gates: earlier rounds ended with a review verdict FAIL that was never acted on.

## Report (fourteen lines at most)

Per item: done or not, and if not the exact reason; the traced mechanism with the file and line of every step; every call site you converted and every one you left alone and why; every open question; the real gate outputs, each with its exit code printed on its own line after your LAST edit (`fmt_rc=`, `clippy_rc=`, `vis_rc=`), and `wc -l` of every file you edited. List every file you touched. A claim you did not observe is not a result.
