# Brief: two race windows of the engine (task #2038)

Base: the combined landing, whose full CI matrix is still running; this lane lands after it as part of the next landing. Sibling lanes work or have finished (create-table-schema, retention-persist, offline-commands, scoped-reads, engine-windows, buffer-config, seed-retention): keep to your subject, and name every file you change outside it.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

## Goal

1. Locks left behind. When a client disconnects while its commit is queued, before `CommitDriver::new` takes over, the row locks of the transaction stay until the server restarts. A guard from the start of `commit_tx_inner` releases them on drop, is disarmed when the driver takes over, and costs nothing when no key is locked. Related: `commit_cleanup.rs` of the server, `execute/core/db_tx.rs` of `shamir-db`.
2. Name to table. A batch authorizes a table by name and resolves the name again later: in between the table can be dropped and re-created or another renamed to that name, and the operation runs on a table nobody authorized. Remember the registration seen at authorization, compare it after the name is resolved (`same_registration`) and refuse with the existing `access_denied`. First check whether grants move with a rename. No extra storage read on the hot path.

Races are proved with a forced interleaving, never with sleeps.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
