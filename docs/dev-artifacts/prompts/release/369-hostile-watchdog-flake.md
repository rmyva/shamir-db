# 369 - flake: hostile-input watchdog expires on Windows in the damaged sidecar corpus (FLAKE, task #2203 follow-up)

Strategy: one rush executor, own worktree and branch `hostile-watchdog-2210`, based on `batch-e-2210`. The orchestrator gates, commits and pushes. Nothing may be built, tested or run.

## Observed (CI, windows lib tests, PR 684, run of the whole lib suite: 9832 tests, 1251 s)

`shamir-server` test `boot::config::diagnostics::backup_online::adapter::port::tests::sidecar_reopen_tests::damaged_sidecar_corpus_authorizes_nothing` failed with `WATCHDOG EXPIRY (2s) in case 'empty_or_prefix'; input[24]=7b; hex(head)=7b22656e6372797074696f6e223a226e6f6e65222c22656e` (panic at `crates/server/shamir-server/src/tests/boot/config/hostile_input/watchdog.rs:28`). The test and the watchdog landed on master (#2203, #680) and passed there; the PR does not touch them. Linux passed. The same run's Windows job also failed two unrelated tests (handled elsewhere): do not touch them.

## Facts to verify by reading

- `watchdog.rs::run_case` runs the body on a worker thread with a 2-second `recv_timeout` and panics with "WATCHDOG EXPIRY" on ANY `Err`, so a worker that PANICS (channel disconnected) is reported as an expiry too: the real assertion message is hidden behind the wrong diagnosis (check whether the default panic hook output of the worker is lost in the captured output).
- `sidecar_reopen_tests.rs` (`damaged_case`, around lines 211-300): the body inside the watchdog does FIXTURE work, not only the code under test: `managed_root()`, two `build_copy` calls, two `fs::write`, then `prune_keep` (directory deletes). On Windows, under a fully loaded runner (antivirus, parallel suite), that file I/O alone can exceed a fixed 2 s. `MATRIX_STRIDE` is already 12 on Windows for the same reason.

## What to deliver

1. Decide the real mechanism (slow fixture I/O under load, a masked worker panic, or a genuine hang of `prune_keep` for this input on Windows) with file and line, and say which evidence supports it and which is missing.
2. Fix at the right layer, WITHOUT raising the 2-second budget and WITHOUT weakening any assertion: (a) the budget must bound only the code under test (build the fixture on the test thread, put only the call that decodes/authorizes/prunes inside the watchdog) for every user of `run_case` in this lane that mixes fixture and subject (list them; change the ones where it matters for this class of failure), and (b) `run_case` must tell a worker panic from an expiry (re-raise the worker's own panic message, keep the "WATCHDOG EXPIRY" text only for a real timeout, keep the case name and bounded hex head).
3. Failure-only evidence per project rules: register the test in `docs/dev-artifacts/design/flake-failure-logs.md` and use `shamir-test-diag` `FlakeGuard` (marks with elapsed time per phase: fixture ready, subject started, subject returned) so the next failure names the phase that ate the time; marks state only what already happened, no secrets, a green run prints nothing new.
4. NOT in scope: dependencies, versions, `#[allow]`, visibility widening, other crates than `shamir-server`, the corpus contents (every case stays), the Linux/macOS full matrix (keep `MATRIX_STRIDE`). Layout: at most 1000 lines per file, at most 7 direct entries per folder (count untracked files), one primary item per file, no inline test modules.

## Acceptance (observable in CI)

`cargo clippy --all-targets -D warnings` and `cargo fmt --check` clean for `shamir-server`; its lib tests pass on Linux and Windows; layout and rust-guard pass; no test lost or weakened.

## Report (at most ten lines)

The mechanism and its evidence, the changes in `run_case` and in each caller, what each budget now covers, the registry entry, line and entry counts, what cannot be verified without CI.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
