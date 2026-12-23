# Brief 2494: review of landing 6

Agent type: `sm`. Read only, in worktree `macos-2478`, branch `landing-6`. Two reviewers, one part each; your launch message names yours. Range: `git diff landing-5..f19bf2bde` (without `docs/dev-artifacts`). You had no part in this work. Briefs of the lanes are next to this file (`2487` to `2493`); judge the code, not the reports.

**Part S, security**
1. The dictionary for a caller with rights on tables only (`admin_interner.rs`, `FieldIdLog`, `MvccStore::field_ids`): can he learn a name that only a closed table uses, through the dump, a registration (id returned, timing, error), a refresh after a rename, a drop and new creation, an aborted transaction, a record he may no longer read? Is a write path missed, so that a name he needs never comes: batch, transaction, replication, recovery, drain, migration, import, seed install? Two first dumps at once, a dump during writes, a failed scan. Memory and time that such a caller can make the server spend.
2. Registration with write on one table: quota and flooding compared with before.
3. The follower's key check before the password (`prod_factory.rs`): several configured keys, a learned key, a key that changes during rotation, the second dial; can an impostor still get a proof, or lock a follower out for good? Reconnect: does every new session repeat all checks of the first?
4. Hello: what a leader now says or leaves out for a repository it cannot describe, and to whom.

**Part C, correctness**
1. The follower: every way the new greeting, back-off, session count and restart of a target can spin, wait without end, skip an event, apply one twice, or hide a real stop. The replay of a rejected batch one event at a time.
2. The digest of a schema with rules: stable over restarts, order of rules and tables, field ids; the same on leader and follower.
3. The resumed migration (`carried…`, `history.rs`): any journal, old or new, that is now judged wrong or runs an operation twice.
4. `flush_all` and the paused removal: a deadlock with a backup, a drop, a migration, a second flush.
5. Subscriptions with reserved field ids, the table of admin replies, the reply of `create_index`: old and new clients and servers, all four clients.
6. `$query` results named by their producer (`producers.rs`, `result_names.rs`, `ref_nav.rs`): a value that is now named wrongly, missing or slower on every batch.
7. Cost on the hot path: the write hook of `FieldIdLog`, the producers' dictionaries, the preflight of subscriptions.
8. Tests that cannot fail or do not test what they say; the new workflow `macos.yml` and what `ci.yml` lost with it.

Report in English, one message: a verdict (ready, or not and why), then findings by severity with file and line, the concrete data and sequence, expected and actual result, how sure you are, and whether this landing brought it. No wishes and no style. Name what you did not read.

Change no file. No compilation, build or test run. No git command that changes the tree, the index or a branch. No sub-agents. Never kill a process.
