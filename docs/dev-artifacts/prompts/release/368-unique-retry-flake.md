# 368 - flake: eight concurrent upserts of one new key exhaust the retry budget (task #2196 follow-up, FLAKE)

Strategy: one rush executor, own worktree and branch `unique-retry-2210`, based on `batch-e-2210`. The orchestrator gates, commits and pushes. Nothing may be built, tested or run.

## Observed (CI, ubuntu lib tests, PR 684, one of 9883 tests)

`shamir-engine` test `query::batch::tests::executor::runner::unique_retry_tests::unique_retry::upsert_race_tests::eight_upsert_writers_same_new_key_settle_to_one_row` (`.../unique_retry/upsert_race_tests.rs`, helper `fixtures.rs` line 248) failed after 0.398 s: `8-writer upsert race: writer #0 must succeed (the get-or-create race closure must retry the target-key loser), got Err(QueryError { alias: "w", message: "implicit SET target row is outside the transaction snapshot", code: None })`. The other 9881 tests passed; the code is already on master (#2196, landed in #680), the PR does not touch it. It ran on a loaded runner (the whole lib suite in parallel). Treat it as a real race, not as test noise.

## Known facts (read the code, do not take them on trust)

- `crates/engine/shamir-engine/src/query/batch/runner/query_runner/fk_isolation.rs`: `retry_on_unique_violation` re-runs the whole implicit attempt at most `UNIQUE_CONFLICT_RETRY_ATTEMPTS` = 3 times, back to back, with no wait between attempts; causes are `TargetIndexMatch` (commit-time or stage-time unique violation on the target index) and `StaleSnapshotTarget`.
- `crates/engine/shamir-engine/src/query/batch/runner/query_runner/arms_write.rs` (the SET arm, around lines 735-880) builds each attempt with `begin_implicit_batch_tx` (fresh snapshot).
- `crates/engine/shamir-engine-table/src/write/set/execute.rs` (around line 168-200): the merge branch finds the committed row through `lookup_existing_for_set` but the tx-aware read `read_one_tx_bytes` misses it because the snapshot is older than that commit, and returns `ImplicitSetSnapshotRace`.

## Hypothesis to confirm or refute by reading

With eight writers, a loser's retry can start a fresh snapshot BEFORE the winner's commit is published to the snapshot/visibility watermark although the winner's unique-index entry (or committed row) is already observable to the lookup. All three attempts then fall into that window within microseconds on a starved runner, the budget is exhausted and the last typed error (`ImplicitSetSnapshotRace`, no code) surfaces to the client. Find the REAL mechanism (which lookup sees what, which version the snapshot is taken at, what the commit visibility wait guarantees), state it with file and line, and say if the hypothesis is wrong.

## What to deliver

1. The fix at the narrowest layer that owns the invariant: a retry after `StaleSnapshotTarget` or `TargetIndexMatch` must not start from a snapshot that cannot see the commit that caused the retry (for example wait, bounded and cancellation-aware, until the repository's visible version has passed the failed attempt's snapshot version, or begin the retry at the latest committed version if the engine already has such a primitive). Do NOT fix it by only raising the attempt budget or by an unproven sleep/backoff; do not weaken the narrow scope documented on `retry_on_unique_violation` (single op, implicit tx only, foreign index violations and every other error never retried).
2. A deterministic test of the invariant that does not depend on timing (use existing test seams; if none, add the smallest test-only seam without widening visibility and without `#[allow]`), plus the existing eight-writer test unchanged. The failing path must be covered: the retry after a stale snapshot sees the committed row and merges.
3. Finding to report, not to fix unless trivial and in scope: when the budget IS exhausted the client receives `QueryError` with `code: None` and the message of the internal signal. Say what the surfaced error should be.
4. Register the flake in `docs/dev-artifacts/design/flake-failure-logs.md` (the test already uses `FlakeGuard`; add marks/notes only if they name the mechanism, never change an assertion or a timing budget).
5. NOT in scope: dependencies, versions, `#[allow]`, visibility widening, other crates than `shamir-engine`, `shamir-engine-table`, `shamir-tx`, `shamir-storage` (only if the owner of the invariant really lives there; say why). Layout: at most 1000 lines per file, at most 7 direct entries per folder (count untracked files), one primary item per file, no inline test modules.

## Acceptance (observable in CI)

`cargo clippy --all-targets -D warnings` and `cargo fmt --check` clean for the touched crates; their lib tests pass on Linux and Windows; layout and rust-guard pass; no test lost or weakened.

## Report (at most ten lines)

The confirmed mechanism with file and line, the fix, the deterministic test and what it proves, the finding about the surfaced error, line and entry counts, what cannot be verified without CI.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
