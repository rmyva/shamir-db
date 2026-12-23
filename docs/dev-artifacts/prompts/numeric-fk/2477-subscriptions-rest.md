# Brief 2477 (subscriptions rest): shared payloads and streams that never end

Task #2477. Agent type: `sh`. Worktree: `replication-identity`, at the head of `next-landing`.

1. **The shared deliver cache mixes subscribers.** Its key (`subscriptions/cache/deliver_cache.rs`, used in `core/bridge.rs`) omits `source_ordinal`, which the payload contains. Two subscribers with different source lists get each other's ordinal; named pushes then fail or name fields from the wrong repository. Add it to the key, then compare every byte the payload depends on with the key (rights, value projection, incarnation, limits) and with the decode cache's key. The hash of the database and repository names stands in for the names there: say whether a collision could hand one database's record to a subscriber of another, and if so key by the names or ids themselves.
2. **A dropped source table leaves its subscription silent.** It ends only when a change of the new table passes the mask and filter. End it at the drop: with the reason `unknown_table`, for a renamed table too (say what is right there), for a dropped repository and database. Use the signal the catalogue already gives (a replaced dictionary is noticed today); no polling. A subscription that replays the journal still delivers the earlier changes first.
3. **An upgraded replica still misses a replacement** made between its position and the Hello version when no earlier change is left to read; and if the Hello fails when the loop starts, the listing is not taken until the loop restarts. Close both, or prove the first cannot be told apart from a legal history and make it fail closed or visible in the status.

Clients: whatever a subscriber sees is the same in Rust, TypeScript, Node and the shell, and documented in `SUBSCRIPTIONS.md` and guide 08.

Sibling lanes: `drop-removes-data` (drops and renames in `db_management`), `client-parity` (clients), `migration-history`, `export-rest`, `repo-buffer`. Do not touch their subject.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

