# #2570 Review: the last repairs of the storage landing

Read-only review of the branch `landing-i`, commits `87ccb0285`, `a60af217f`, `36d4c81d8` and `44b0b980c`. Read the code yourself; the claims below are what the commits intend, not facts.

1. `87ccb0285` (#2568): `index_undo_op` (`shamir-engine-repo`, `index_undo.rs`) reads the previous values of all postings of a commit with one `get_many` instead of one `get` each. Is the record the same as before in every case: a key named twice in one commit, a record that already holds vector rows, a retry of the same commit, a value that is still only in the write buffer of the info store? Does every `Store` implementation and wrapper give `get_many` the same answer as `get`, with the order of the keys? Are the locks that keep other commits off these keys still held over the read?
2. `a60af217f` (#2572): `version_at_or_before_ts` also counts commits by `pending_ts`. Can it name a version that never becomes visible, or miss one while the drain moves it from `pending_ts` to the index? Do readers wait for visibility before they read at that version?
3. `36d4c81d8`, `44b0b980c` (#2572): a commit replayed from the WAL keeps the time of its event header. Which replay paths do not go through `write_replayed_to_history` (warm drain after a restart, orphans, `replay_to`, follower recovery), and do they still stamp the time of the restart? Can replay overwrite a correct stored time with a worse one? What do purge by age and retention do with the restored times?
4. `36d4c81d8`: `get_current_bytes` seeds the cell only when history holds the newest version. Is there another place where a cell can end up older than the overlay?
5. Cost: how many trips to the store does a commit of 100 rows with a unique, a hash and a full-text index now make because of #2568, and is there one that can still be saved without weakening the undo?
6. Do the new tests fail without the repairs?

Rules: `00-common.md`, sections "Boundaries" and "Compile / build / test policy", are binding. Change nothing, no git command that writes, no build and no test run, no further agents. Report each finding with file and line, the exact sequence that shows it, and "proven in code" or "suspected"; then what you found sound; then what you did not check. No findings is a valid answer. Leave out style.
