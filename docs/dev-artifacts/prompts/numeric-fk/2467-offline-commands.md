# Brief: offline commands started as root (task #2467)

Base: the combined landing (`ed9a72fcc`), whose full CI matrix is still running; this lane lands after it as part of the next landing. Three sibling lanes work at the same time (create-table-schema, retention-persist, offline-commands, scoped-reads): keep to your subject, and name every file you change outside it.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

## Goal

`recover-superuser` gives up root before it touches the data directory (`crates/server/shamir-server/src/boot/policy/superuser_recovery/data_owner.rs`), because the service account controls every name in it.

1. Every other offline command that writes into the data directory (`restore`, `release-quarantine`, version stamp and migrate, seeds, imports: find them all) has the same weakness when an operator runs it as root. Apply the same switch in one shared place. A command that creates a NEW data directory, or must read a source the data owner may not read, needs its own decision: state it.
2. Windows: refuse reparse points at any depth of `users/` and `server_meta/`, not only at the top.
3. A recovery is recorded only in the key audit of the user directory. Record it in the server's tamper-evident audit log too, without breaking its chain.
4. `RepoCore::bump_history_epoch_admitted` is public and skips the `forget_dictionary_incarnation` of its `RepoInstance` wrapper: move the forget into the core method.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
