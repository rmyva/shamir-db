# 436 - Windows flake: `function_create_resumes_all_three_crash_windows` hits the 30 s fixture step bound (#2236)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `flake-win-fncrash-2210`, based on upstream master. The orchestrator gates, commits and pushes. Nothing may be built or tested.

## Evidence (CI ground truth, upstream PR 695 run, `cargo test lib (windows-latest)`, attempt 1; attempt 2 passed with no code change)

```
FAIL [30.351s] shamir-db shamir_db::tests::ddl_contracts::schema_migrations::function_family::crash_tests::function_create_resumes_all_three_crash_windows
test result: FAILED. 0 passed; 1 failed; ... finished in 30.29s
panicked at crates\engine\shamir-db\src\shamir_db\tests\ddl_contracts\schema_migrations\function_family\helpers.rs:30:10:
function-family fixture step timed out: Elapsed(())
```

Timings of the sibling tests of the SAME family in the SAME run (all passed, but slowly; ordinary tests of the crate take 0.07 s):

- `completed_function_with_replaced_code_refuses_resume_without_replay` 42.7 s
- `legacy_idless_stale_source_row_is_removed_on_retry` 21.6 s
- `synthetic_pending_bind_is_deferred_before_replay_and_next_effect` 18.6 s
- `alters_only_optimization_and_renames_both_registrations` 7.9 s
- two pure reopen tests (`groups_survive_reopen`, `resource_meta_survives_reopen`) 6.5 s each

So on the Windows runner under nextest parallelism a persistent fjall open/close costs seconds, and the failing test does three such windows. Read facts, not guesses:

- The failing test runs 3 windows; each window is wrapped in an OUTER `bounded(async { ... })` (30 s, `helpers.rs::bounded`) that contains `persistent_owner_db`, `journal_prefix`, `reopen` (flush, drop, reopen), `assert_resumed` and more `bounded` steps. `init_waiting_for_locks` inside it retries `FjallError: Locked` for up to 60 s, which is LONGER than the 30 s outer bound.
- The panic message does not say which step expired.

## Work

1. Find where the time goes and which bound fired. Read `persistent_db()` (`schema_migrations/helpers.rs`), `ShamirDb::init`, `flush_all_for_test`, the drop path of a persistent `ShamirDb` (background tasks, fjall keyspace close, handle release on Windows), the function create/admit path (is a wasm module compiled on each `create_function`?), and name the dominating cost and the exact bound that fired (outer window, or one step). Decide from the code. State in the report why it is intermittent (load dependent) and why the siblings pass.
2. Fix the CAUSE at the narrowest layer that owns it. The bound arithmetic must hold by construction: an outer bound may not be shorter than the work it contains (the 60 s lock retry inside a 30 s outer bound is a contradiction), and one test must not accumulate three expensive windows when the windows are independent. The expected shape: one test per crash window (a shared async helper parametrised by `CrashWindow`, three `#[test]` entry points), the same for the other three-window tests of the family in `crash_tests.rs` (validator create, function rename, ...) so the class is fixed once; remove the redundant outer `bounded` wrapper, keep per-step bounds. If the dominant cost is a real production slowness (for example a close that waits on a poll interval), say so first in the report and make the smallest production fix with a test. A raised timeout, a sleep, a retry loop or a swallowed error is NOT a fix; never weaken an assertion; do not lower the number of windows covered.
3. Make the next failure name its step: `bounded` takes a static label and the timeout panic prints it (update every call site in the family; keep the labels short and secret-free).
4. Register the flake and add failure-only diagnostics per the repository rule ("Every flaky test carries failure-only diagnostics" in `CLAUDE.md`): add an entry to `docs/dev-artifacts/design/flake-failure-logs.md` (read its format first) and instrument the test with `shamir-test-diag`'s `FlakeGuard` (timeline marks per phase: owner db ready, prefix journaled, reopened, resumed; `shamir-test-diag` is already a dev-dependency of `shamir-db`, so no manifest change is needed).
5. Keep the layout limits: `crash_tests.rs` is 456 lines and the folder `function_family` has 6 entries (limit 7). If the split pushes a file over 1000 lines or the folder over 7 entries, move the shared pieces into a subfolder instead.

## Do not touch

Manifests, versions, other tests outside the function family, production code unless the cause is genuinely in production.

## Hard constraints

- No dependency or version change (no crate, npm package, action, tool or image pin), no tag or release. Where the work seems to need one, say so in the report and stop that part.
- No machine paths in any file you write.

## Allowed local checks (the only ones)

`python -I scripts/ci/check_layout.py`; `rustfmt --edition 2021 <file>` on every Rust file you changed; reading files. NO cargo of any kind (the orchestrator runs the gates for the crates you name), no npm, no test run, no git mutation (the orchestrator commits). Re-read every changed file at the end for imports, privacy, unused items, module paths and `cfg(test)` gating, because CI cannot show them early.

## Report (at most fifteen lines)

The root cause (which cost dominates, which bound fired, why intermittent); what changed (files, line counts); the flake registry entry; what breaks if the fix is reverted; the exact `rustfmt` and `check_layout.py` exit codes; the crates to gate; what is NOT done and why.

Crates to gate: shamir-db.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
