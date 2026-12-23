# Brief: a schema given to create_table is enforced (task #2468)

Base: the combined landing (`ed9a72fcc`), whose full CI matrix is still running; this lane lands after it as part of the next landing. Three sibling lanes work at the same time (create-table-schema, retention-persist, offline-commands, scoped-reads): keep to your subject, and name every file you change outside it.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

## Goal

1. `handle_create_table` (`crates/engine/shamir-db/src/shamir_db/execute/admin_ddl/admin_table_index.rs`) never reads `op.schema`, although the field and the builders promise that the rules are active from creation. Make it true: the table and its rules appear together or not at all, also after a crash between them; `if_not_exists` on a present table changes nothing; every check of `set_table_schema` applies (foreign keys need `Manage` on the parent and an index, unique needs an index). The same inside a schema migration (preflight, postcondition, resume), replication and logical export.
2. Task #2466: a foreign key names its parent by name. A reviewer read that renaming or dropping a referenced table is refused. Prove it with a test, directly and in a migration, dictionary of the parent's repository included; fix it if it is not so.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
