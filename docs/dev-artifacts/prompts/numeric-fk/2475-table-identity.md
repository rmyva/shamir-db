# Brief 2475: data never follows a table name to another table

Task #2475. Agent type: `sh`. Worktree: `table-identity`.

## Findings (read from code, not reproduced; prove each with a test first)

1. **Medium, in master too: a parked transaction writes into another table.** Staged writes are keyed by a hash of the table name (`crates/engine/shamir-engine-table/src/table_manager/accessors/table_accessors.rs`, near line 151); commit looks the current store up by that key (`crates/engine/shamir-engine-tx/src/commit/pipeline/phase/commit_phases.rs`, near line 688) and authorizes only `Write` on the database (`crates/engine/shamir-db/src/shamir_db/execute/core/db_tx.rs`). A user stages rows for table `x`; `x` is dropped and created again, closed, by someone else; the commit puts the rows into the new table.
2. **Journal entries of a dropped table.** Entries name a table by the same token. Entries of a dropped `t` that are committed but not drained may be applied to a new `t`, live or in recovery after a restart. Also check a rename followed by a create under the old name, and what a replication follower does with such entries.
3. **Low: the name check does not check the table that was resolved.** `is_current` looks the name up again (`crates/engine/shamir-db/src/shamir_db/execute/core/scope_pin/name_pins.rs`, near line 87) after `resolve`. Compare the pinned registration with that of the returned `TableManager`.
4. **Low, in master too: `chmod`, `chown`, `chgrp`** read and write the metadata by name without the control lock (`crates/engine/shamir-db/src/shamir_db/execute/admin_meta/admin_access.rs`, near lines 330, 438, 521). Hold the lock across authorize, read and write, as schema rule changes do now.
5. **Publications and replication profiles** that name a dropped database or repository survive and apply to a new one of the same name. Decide what a drop does with them (refuse or remove, whichever matches how a bound subscription is treated today) and document it.

## Work

Fix 1 and 2 at one root if you can: the table incarnation (`store_id`) already exists. A changed incarnation refuses the commit with an existing typed code that tells the client to start again; nothing of the transaction is applied. Old journal formats must still be read: state exactly what happens to an entry without an incarnation. No per-row cost on the hot path beyond a comparison of ids already at hand. If finding 2 needs a journal format change, keep the reader of the old form and add a recovery test for both.

## Limits

Sibling lanes: `journal-holds` (`seed/hold.rs`, `retention.rs`, replication handlers, wire dictionary) and `background-registry` (shutdown). No edits in their subject. No new wire code unless no existing one fits; say so if you need one.


## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: the NEXT landing (branch `next-landing`: retention, create_table schema, buffer configuration, scoped reads, engine windows, seed retention, offline commands, table publication, drop-removes-data, client-comfort), which is being compiled now. Sibling lanes work at the same time (journal-holds, table-identity, background-registry): keep to your subject, and name every file you change outside it.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

