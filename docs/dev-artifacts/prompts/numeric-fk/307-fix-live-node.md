# Brief: live Node client (task #2307)

The live Node run of the combined landing (commit 1253176ec, Windows, release server) passed 167 tests, failed 12 and was aborted in `23-key-login.test.js`, so the files after it never ran. Sibling lanes own everything else.

For every failure decide first whether the PRODUCT or the TEST is wrong, and say why. A wrong product is fixed in the product. A test is changed only when an intended change of this landing made its expectation obsolete (name the commit); it must keep testing the same thing. Then look for the same mistake in places the failing tests do not reach: other tests, all clients, examples, documentation.

The launch message names the log files (outside the repository).

## Group

1. The abort: an unhandled rejection from `argon2-browser` ("fetch failed") kills the runner in `23-key-login.test.js`. You met its cousin in `e2e-operator`. Find the first cause: a Node user who loads the client must not lose the process this way.
2. The 12 failures (`crates/client/shamir-client-node/tests/e2e/tests/`: 03, 08, 09, 11, 13, 19, 20, 22). Known changes of this landing: refusal codes have their own numbers, server text no longer travels, rows are named. Suspicious, prove each: 03 "expected `unknown_db`, got `unknown_table`"; 11 and 19 named members missing from DDL replies; 22 "does not retry uncertain apply: expected ledger, got undefined"; 09 `timeout` not retryable.
3. Read the files that never ran (24 and later) and the rest of 23 for the same expectations.
4. The runner must report a summary even when one file dies, so that a crash cannot hide the files after it.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
