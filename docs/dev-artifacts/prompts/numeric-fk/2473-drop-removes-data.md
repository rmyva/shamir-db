# Brief: DROP removes the data (task #2473)

Base: the NEXT landing (branch `auth-gaps-merge-2454`: retention, create_table schema, buffer configuration, scoped reads, engine windows), which is being compiled now. Sibling lanes work at the same time (offline-commands, seed-retention, table-publication, drop-removes-data, client-comfort): keep to your subject, and name every file you change outside it.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

## Goal

`DROP REPO` leaves `data_root/<db>/<repo>` on disk. A repository created again under the name reopens that directory: the old name dictionary and metadata survive and the old table data stays as orphaned keyspaces. Deleted data is not deleted, and the next owner of the name inherits the old words.

1. After a drop the data is gone from disk as soon as nothing uses it, also when the server dies in between: a durable tombstone, finished at the next start. A drop never waits for a long reader and never removes what a rename or a new creation now owns; a new repository never opens an old directory.
2. The same for `DROP DB` and `DROP TABLE`, for a cancelled creation, and for repositories left behind by earlier versions (find them at start, report them, never delete them silently).
3. Backups taken before keep their data. The documentation says exactly what each DROP promises, including replication followers and the write-ahead journal.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
