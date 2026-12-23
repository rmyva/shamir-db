# Brief 2474: one journal hold per follower

Tasks #2199 (two findings of the security review, they block landing 2) and #2474. Agent type: `sh`. Worktree: `journal-holds`.

## Findings of the review (read from code, not reproduced; prove each with a test first)

1. **All followers of one artifact share one hold.** The hold id is the manifest digest (`crates/server/shamir-sync/src/sync/replication_seed/export/exporter.rs`). A pull raises the floor to the puller's position and a caught-up puller removes the hold (`crates/engine/shamir-engine-repo/src/seed/hold.rs`). F1 and F2 are installed from one export, F1 catches up, the hold goes, F2 fails with `seed_horizon_above_bookmark`.
2. **A live follower without progress can fill the source's disk.** Every pull extends the expiry, whether or not the position advanced (`hold.rs`, called from `crates/server/shamir-server/src/engine/db_handler/handlers/repl_handler.rs`). While a hold lives, `declare_gap` certifies no gap (`crates/engine/shamir-engine-tx/src/recovery/clean_horizon/retention.rs`), so the journal passes `wal_retention_max_bytes` without end. `docs/guide-docs/guide/09-seed-recovery.md` promises that the growth stops at the expiry.
3. A replicator that knows the digest can release another follower's hold, or keep it alive, by pulling with a chosen `from_version`.
4. Cancelling a hold is not written to the audit log.

## Work

1. A hold belongs to one follower, bound to an identity the source can check (look at what a pulling session already proves: user, follower or subscription identity). The export's hold stays for followers not seen yet, until its expiry; a follower's first pull creates its own hold from it. One follower's progress, release or expiry never touches another's. Bound the number of holds per repository and say what happens at the bound.
2. The expiry is extended only when the position advanced. Add a byte limit for what a hold may keep (default derived from the existing retention setting, documented); past it the hold is given up with a clear log line and metric, and the follower gets its existing typed answer.
3. #2474, on the same mechanism: a follower that starts from version 0 without a seed gets a hold with its first pull.
4. #2474: list and cancel holds on a RUNNING server, for a superuser: a wire request, in Rust, TypeScript, Node and the shell, with the audit entry of finding 4 (the offline command writes it too, if the offline commands have an audit path). Follow how the neighbouring operator requests are built (`listShapeStats`, `operatorStatus`), including the wire dictionary, the generated tables and the shared vectors. Registered numbers are append-only.
5. Guide `09-seed-recovery.md`, the protocol documents, `CHANGELOG.md`.

## Limits

Sibling lanes: `table-identity` (table names and transactions in the engine) and `background-registry` (shutdown). No edits in their subject.


## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: the NEXT landing (branch `next-landing`: retention, create_table schema, buffer configuration, scoped reads, engine windows, seed retention, offline commands, table publication, drop-removes-data, client-comfort), which is being compiled now. Sibling lanes work at the same time (journal-holds, table-identity, background-registry): keep to your subject, and name every file you change outside it.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

