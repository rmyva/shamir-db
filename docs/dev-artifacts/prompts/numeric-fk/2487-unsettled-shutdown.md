# Brief 2487: a clean shutdown finds unsettled versions

Task #2478. Agent type: `sm`. Worktree: `macos-2478`, branch of the same name, cut from `landing-5`.

One run of the library tests on macOS (14746 of 14747 passed) failed in `a_start_keeps_old_journal_writes_out_of_a_table_created_again` (`crates/engine/shamir-db/src/shamir_db/shamir_db/db/db_management/catalogue_repair/tests/renames_tests.rs`) at `flush_all`:
`unclean shutdown: [("__system__/system", "unsettled versions at clean shutdown")]`.
The check is `finish_clean_shutdown` in `crates/engine/shamir-engine/src/repo/instance/repo_instance/lifecycle/durability_repo_impl.rs`: after quiescing commits and flushing, the completion watermark of the version gate is below the last allocated version. Linux and Windows have not shown it. The test creates a repository, renames a table, adds one, writes and shuts down; the repository concerned is the system store.

Find the mechanism from the code. Who allocates a version in the system store and can still hold it, or has dropped its guard without settling, when `flush_all` runs: background tasks after a rename or a create, detached work (`spawn`, lifecycle workers, cleanup), non-transactional writes that `quiesce_commits` does not count, the order of settle and acknowledgement of a write (a caller may continue before its own version is settled)? Name the sequence of steps with file and line, and say what a user sees: a false "unclean" after a normal stop, a replication gap or history bump on the next start, or lost data.

Then repair the cause: a shutdown waits, inside its budget, for the versions already allocated, or the writer settles before it acknowledges; whichever the code shows to be right. A bare retry or a longer sleep is no repair. A regression test that makes the interleaving certain (a pause seam that exists, or a guard held by the test), not one that hopes for it. If several mechanisms are possible and the code does not decide, add failure-only diagnostics that will (`FlakeGuard` from `shamir-test-diag`, and the blocker list of the gate diagnostics in the error text), register the test in `docs/dev-artifacts/design/flake-failure-logs.md`, and say which mechanisms remain.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

