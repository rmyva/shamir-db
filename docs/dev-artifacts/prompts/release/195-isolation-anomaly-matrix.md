# 195 - CRASH-AND-ISOLATION-EVIDENCE step 2B: the isolation anomaly matrix, every advertised level (task #2133, part B)

Strategy: ONE rush executor session `isolation-matrix-1` on branch `isolation-matrix` (worktree `isolation-matrix`), base = `origin/master` at `ffceb826a`. Tests (and test helpers) only, in the crate `shamir-engine`. Sibling lanes in other worktrees, do not touch their scopes: a crash-kill lane (`crates/server/shamir-server/tests/**`), an index-build recon lane, a scale lane, an oracle lane.

## Goal and why

0.1.0 advertises Snapshot, Serializable (SSI) and Pessimistic isolation. The reconciliation of step 1 built a table of six anomalies (dirty read, non-repeatable read, phantom, lost update, write skew, read skew) against the three levels and found many cells "not verified": no test proves the guarantee, and none documents the anomaly that the level is allowed to show. The cells found missing:
- `snapshot`: write skew, cross-row read skew;
- `serializable`: dirty read, repeated read, cross-row read skew; the streaming-range phantom (documented as NOT detected, `docs/guide-docs/KNOWN_LIMITATIONS.md` section 1 and `docs/guide-docs/guide/02-durability.md` section 2) must be pinned as a documented-limit schedule, separately from the indexed and table-scan phantoms that are already covered;
- `pessimistic`: dirty read, repeated read, phantom, write skew, cross-row read skew.

Already covered (do not duplicate, reuse their helpers): snapshot dirty read (`list_stream_tx_isolation_other_tx_does_not_see_staged_insert` in `crates/engine/shamir-engine/src/table/tests/read/streaming/stream_tx_tests.rs`), snapshot repeated point read, phantom visibility and lost update LWW (`src/tx/tests/commit/lifecycle/acceptance_tests.rs`), SSI phantoms (`src/tx/tests/preparation/ssi_phantom_tests/`), SSI same-key conflict and write skew (`acceptance_tests.rs`, `src/query/batch/tests/executor/tx/interactive_tx_tests.rs`, `ssi_tests.rs`), pessimistic lost update (`src/tx/tests/preparation/serializability/pessimistic_lost_update_tests.rs`). The full table with the evidence is in the step 1 report on another branch, which you cannot read from your tree: the cell list above is the part you need. Verify each "missing" cell by a quick search of the tree before you write its test (a cell that already has a test is reported, not duplicated).

## What to build

For every missing cell one DETERMINISTIC schedule test (explicit interleaving by awaiting between steps, no sleeps, no timing assumptions), named `<level>_<anomaly>_<guaranteed|allowed|documented_limit>`:
- where the level GUARANTEES the absence of the anomaly: the test runs the schedule and asserts the anomaly does not appear (or the offending transaction aborts with the documented error);
- where the level ALLOWS the anomaly (documented, or evident from the code; derive each expectation from the code and the documents, never from the level's name): the test runs the schedule and asserts the anomaly DOES occur, with a one-line comment naming the document that allows it, so that a later change that silently strengthens or weakens the level turns a test red;
- where neither the code nor the documents decide the expectation (for example a Pessimistic range phantom whose lock granularity is not stated): do not guess. Write the test only if you can derive the behaviour by reading the code with certainty; otherwise list the cell as "undecided" in the report with the question for the owner.

Use the existing test helpers and fixtures of the neighbouring files; follow the Test organisation rules (a `tests/` folder per module, topical files, `mod.rs` manifest only, one primary item per file). The new tests are REGULAR tests (not `#[ignore]`, no new workflow): they are deterministic and fast and run in the existing CI.

## Acceptance (observed in CI, never run locally)

`cargo clippy -p shamir-engine --all-targets -- -D warnings`, formatting, layout and the rust-guard structure rules pass (no inline `#[cfg(test)] mod`, no local `use`, no visibility widening, no new `#[allow]`); each test is bounded (no unbounded await, use the helpers' timeouts); the report lists the final 6 x 3 matrix with, per cell, the test name or "undecided".

## Out of scope, do NOT touch

Production code (if a schedule shows a real product bug, keep the test, report the mismatch first and do not weaken the assertion), CI workflows, versions and dependencies, other crates.

## Report additions

FIRST LINE: whether any worker ran a build or a test (it must not). Then the final matrix, the list of cells you found already covered after all, every "undecided" cell with its question, every product behaviour the tests pin that surprised you, files created and the direct-entry count of every folder you added a file to.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per source file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Comments in code are as short as possible. No machine path, drive letter, user name or temp folder in any repository file.

## Gates after your LAST edit, each with its real exit code, in this order

`cd <WORKTREE> && ` then `cargo fmt -p shamir-engine` (write; check the rc: a file that does not parse is silently skipped) and ONE `cargo clippy -p shamir-engine --all-targets -j 1 -- -D warnings`, `python -I scripts/ci/check_layout.py`, `python -I <ORCH>/vis_widen_base.py <WORKTREE> ffceb826a`. An exit code from before the last edit is not a result. `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository.

## Report (twelve lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result. Anything you believe needs a build or a test run: say so here, do not run it.
