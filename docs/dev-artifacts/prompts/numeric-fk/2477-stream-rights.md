# Brief 2477 (stream rights): what a subscription may still deliver after a drop

Task #2477. Agent type: `sh`. Worktree: `replication-identity`, at the head of `next-landing`. Continues `2477-subscriptions-rest.md`. Findings of the security review, by reading the code; prove each first. Paths under `crates/server/shamir-server/src/engine/subscriptions/` unless named.

1. **After a drop the rights check passes for everyone who can reach the repository.** `core/rights.rs:49`: a missing table record reads as open (`shamir-db` `shamir_db/access/meta.rs:153`). Bob replays a long backlog, the owner revokes Bob's read right and drops the table: the rest is delivered, rows written after the revocation included. A source that is gone is not authorized against a missing record: deliver only what the last known record allowed, or end the stream. Decide with a reason and look for the same mistake in other places that authorize by name after a drop (cursors, `changes_since`, `get_record`, replication pull, operation status).
2. **A resume on a re-created name replays the old table's rows under the new table's rights** (`core/dictionary_watch.rs:193`, `at <= history_through`). An owner-only `t` is dropped, an open `t` is created, Bob subscribes from version 0 and gets the old rows. Refuse or end at a change whose recorded incarnation differs from the opened table's; say what a change without a recorded incarnation (older journals) does, and fail closed. The same question for `changes_since` with a repository read right.
3. **One dropped table ends a multi-repository stream early for the others** (`journal/journal_drain.rs:166`): events already committed in the other repositories are not sent. Drain every repository to its version at the moment of the drop, then end.
4. **The follower's note about tables taken on trust does not survive a restart** (`shamir-sync` `replication/identity_fence/trusted_tables.rs:25`). Keep it durably until the operator clears it by a reseed or the table is recorded by a proof; status shows it after a restart.
5. Every write path must record the incarnation of its table in the journal, otherwise point 2 cuts off a legal tail. List the write paths (batch, transaction, stored procedure, cascade, migration backfill, follower apply, import, seed) and where each records it.

Documentation: `SUBSCRIPTIONS.md`, guides 07 to 09, `CHANGELOG.md`.

Sibling lanes: `drop-removes-data` (writing batches, interrupted changes), `client-parity` (clients), `migration-history` (schema constraints), `repo-buffer` (counts, caches). Do not touch their subject.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

