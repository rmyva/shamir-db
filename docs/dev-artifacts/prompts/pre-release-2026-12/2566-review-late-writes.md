# #2566 Review: rows not yet in the store

Read-only review of one commit, `fcf899988` (branch `pre-release-2548`; it is also merged into `landing-i`). Read the code yourself; the claims below are what the commit intends, not facts.

Background: since `7b48b1f10` the background drain moves a commit from the WAL into the table store only after the WAL's own fsync, so rows stay in the in-memory overlay for longer.

The commit intends:

1. `snapshot_stream_impl` (`shamir-tx`, `mvcc_history.rs`) never hands out more rows than the requested batch.
2. A journal entry of a table without a store id does not reach a later table of the same name in the running process: `RepoCore::free_name`, `name_freed`, `replaced_tables`, `StagedIncarnations`.
3. A table rename fsyncs the WAL before it writes overlay rows into the history store.

Answer:

1. Is each intent met on every path: the drainer (all phases, orphans included), cold recovery, index postings and counters, drop, rename, rename recovery, a create that failed halfway, replication and seed install?
2. Can a write that must be kept now be skipped? Look at tables without a store id that stay, at entries without an incarnation written by tables that have an id, and at the version bound against commits still in flight.
3. Does any other code rely on the overlay being drained soon after a commit, as the export did? Search for readers that go to the history, data or info store directly, and for checks that compare a batch or page with a limit.
4. Can the new WAL fsync in the rename block or deadlock under the write permit, or on a repository in memory?
5. Do the three new tests fail without the fix?

Rules: change nothing, no git command that writes, no build and no test run (they run in CI). Report each finding with file and line, the exact sequence that shows it, and whether you proved it in the code or only suspect it. No findings is a valid answer. Leave out style.
