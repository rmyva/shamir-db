# Brief: a table is never visible before its owner and mode (task #2038)

Base: the NEXT landing (branch `auth-gaps-merge-2454`: retention, create_table schema, buffer configuration, scoped reads, engine windows), which is being compiled now. Sibling lanes work at the same time (offline-commands, seed-retention, table-publication, drop-removes-data, client-comfort): keep to your subject, and name every file you change outside it.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

## Goal

SECURITY, left over from the lane engine-windows.

1. Creating a table registers it before its owner and mode are saved, and a rename saves the row before it swaps the registration: a batch in between sees an open table. The path of `create_table` with a schema (`schema_table_create.rs`) publishes only after the durable row; make creation and rename of tables work that way, and check repositories and databases for the same gap.
2. Schema rules, buffer configuration, retention and engine migration authorize a table name and act on it later: re-check the registration with `NameHeld`, as `drop_table` and `rename_table` now do.
3. A name without a catalogue row counts as open. Find who depends on it; close it if nothing legitimate does, otherwise say what does.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
