# Brief 2477c: security review of landing 3

Task #2477. Agent type: `sm`. Read only, in worktree `landing-3`. Range: `git diff next-landing...landing-3` at the time you start; name both commits in the report. Landing 2 (`next-landing`) was reviewed apart, except `192f0b458` (readers of large integers), which belongs to this review.

Read first, in this order:

1. **Interrupted changes** (`ff60439cc`): the proof that a refused migration step changed nothing (`schema_migration/apply/effects/refusal.rs`), after which the fence is released; the operations carried over to a corrected body (`carried.rs`); when a rename or a drop claims its commit; what a closed connection, a kick and a logout stop, interactive transactions included; the bound on running writes and the byte budget.
2. **Own signer and exported session** (`21e837a6a`): what is signed, what is checked before it is sent, copies of secrets, use of a state after logout, the Node callback.
3. **Values** (`71b1124fc`): one stored form; the record counter under concurrent deletes and updates (`finalize_reservation`, `count_removed_meanwhile`), above all a cell that was evicted while an older snapshot still lives, a retry, recovery and replication; whether a wrong count can make a rule bound or keyset paging skip rows.
4. **Rights of subscriptions and cursors** after a table is dropped, renamed or created again; exact counts after a restart; the ceiling of the read caches; schema constraints that are refused; new Node calls.

Look for: a bypass of rights, data shown to the wrong user, lost or duplicated writes, a wrong answer, a deadlock, a secret in a log or an error, input of a peer that stops the process or grows without bound.

Report in English, one message: a verdict (may land, or may not and why), then findings by severity, each with file and line, a concrete sequence that triggers it, how sure you are, and whether this landing brought it or it was there before. No wishes and no style. Name what you did not read.

Change no file. No compilation, build or test run: no `cargo`, no `npm`, no `tsc`, no `vitest`. No git command that changes the tree, the index or a branch. No sub-agents. Never kill a process.
