# Brief: GRANTABLE-RIGHTS (task #2465) - `compiler://` and schema rules follow granted rights

## Why

Two places decide by "superuser or nothing" or decide differently on two paths:

1. `compiler://` is closed to everybody but a superuser (task #2449 closed it; before, the owner's rule #607 allowed more).
2. `SetTableSchema`, `AddSchemaRule`, `RemoveSchemaRule` need a superuser when sent directly, but a database manager can run them inside a schema migration.

## Goal (owner's decisions, verbatim: "whoever was given the right, can" and "it must be configured through rights")

1. Access to `compiler://` follows the rights granted on that resource: a superuser always passes; anybody else passes exactly when a grant says so; without a grant it stays closed.
2. Changing a table's schema rules follows a granted right, and the direct operation and the migration path (plan, apply, resume, rollback) enforce the SAME check. No path is looser than the other.
3. The rights can be granted and revoked through the ordinary grant operations of every client that offers them, and the documentation of the access model says which right controls each.

Read the access model first and choose the right that fits it; prefer an existing action on an existing resource over a new one, and justify the choice in the report. Say exactly who can do these things now who could not before, and the reverse.

Tests, on a real server (`crates/devtools/shamir-e2e`): without a grant refused, with a grant accepted, after revoke refused again, for both areas and both paths; a database manager without the right cannot weaken rules through a migration.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
