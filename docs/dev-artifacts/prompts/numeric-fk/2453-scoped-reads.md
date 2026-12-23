# Brief: reads and subscriptions declare their dictionary (task #2453)

Base: the combined landing (`ed9a72fcc`), whose full CI matrix is still running; this lane lands after it as part of the next landing. Three sibling lanes work at the same time (create-table-schema, retention-persist, offline-commands, scoped-reads): keep to your subject, and name every file you change outside it.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

## Goal

DATA INTEGRITY. `SELECT *`, a subscription without a filter, `GetTableSchema` and `changes_since` carry no field ids, so the server does not ask for the dictionary, yet the reply is keyed by ids. A client that still holds the dictionary of a dropped and re-created repository gives the values wrong names and may write them back.

1. The server requires the scope for every read of data and every subscription; a stale one is refused with `dictionary_mismatch` before anything runs. All four clients send it, refresh on the refusal and repeat the request once by themselves where that is safe.
2. A client without any dictionary (first contact) must still be able to read: say how.
3. Check that the clients accept the closing event of a replaced repository in the modes records and keys, and whether a repository re-created at the same path shares storage with the detached one.
4. Task #2333: prove for the Rust, TypeScript and Node clients that password login, key login and reconnect all deliver the dictionaries, that the client uses them, and that a new word written by somebody else is learned by one refresh. The Rust client's `resolve_field` and `field_name` do not see the dictionary delivered at login: make them.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
