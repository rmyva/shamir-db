# 188 — CRASH-AND-ISOLATION-EVIDENCE step 1: what the existing tests already prove (task #2133, read-only reconciliation)

Strategy: ONE rush executor session `recon-2133-1` on branch `recon-2133` (worktree `recon-2133`), base = `origin/master` at `ffceb826a`. READ-ONLY on the product: you write exactly ONE new file, the report named below. Sibling lanes run in other worktrees; you touch none of their scopes.

## Goal and why

For the first 0.1.0 release the database must back two promises with evidence, on a single node: (1) "an acknowledged write is not lost" after a crash or kill, and (2) "the declared isolation level holds". A review on 2026-12-04 searched by name and found: in-process recovery tests, a real `SIGKILL` only in `seed_recovery_e2e`, a nightly stress job only for `@oracle` / `mvcc_store`; and did NOT find, by search, a repeated kill-under-write cycle, an isolation anomaly table, a long memory run or a disk-full scenario. That was a search, not an audit. Establish the truth by reading the code, the tests and the workflows, so that the next step (adding what is really missing) is sized from facts.

## What to establish, for each of the four claims

A. Kill under write: an acknowledged write survives a hard kill of the server process (real process kill, not an in-process simulation), repeated, on one node, on every durability setting the product offers.
B. Isolation: for every isolation level the documentation or the code advertises, a table of anomalies (dirty read, non-repeatable read, phantom, lost update, write skew, read skew) with the test that proves the guarantee or the test that documents the allowed anomaly; also the documented level itself (quote it with its path).
C. Memory: any test or job that runs long enough to show unbounded growth (leaks, caches, interner, journal, subscriptions, cursors, sessions).
D. Disk full and I/O failure: what the server does on a full disk or a failed fsync during write, WAL append, checkpoint, backup and import: any test, any documented behaviour.

For each claim give a verdict `COVERED` / `PARTIAL` / `MISSING`, with evidence: test path and name, the workflow file and job that runs it, when it runs (every PR, nightly, weekly, manual only), what it proves and what it does NOT prove. Quote every promise the documentation makes about durability and isolation (README, guide, `KNOWN_LIMITATIONS.md`) with its path, because the evidence is judged against those words. For each `PARTIAL` or `MISSING`: propose the smallest test that would close it, where it would live, which CI job would run it (nightly, never the per-PR tier), an effort estimate in days, and what harness already exists to reuse.

## Acceptance

One file `docs/dev-artifacts/reports/2026-12-05-crash-isolation-coverage.md` (create the folder if it is absent), at most 250 lines, English, with a summary table of the four claims first and the evidence per claim after it; every statement carries a path and a name that exists. A statement you could not verify says "not verified". The same table goes to your final message. Do not edit anything else.

## Out of scope, do NOT touch

Every other file, every workflow, every test; do not add tests; do not run anything.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per source file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Comments in code are as short as possible. No machine path, drive letter, user name or temp folder in any repository file.

## Gates after your LAST edit, each with its real exit code

`cd <WORKTREE> && python -I scripts/ci/check_layout.py` (it reads only Git-listed files: say which new files it could not see and count the entries of every folder you added a file to). No cargo command is needed in this lane. An exit code from before the last edit is not a result.

## Report (twelve lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result. Anything you believe needs a build or a test run: say so here, do not run it.
