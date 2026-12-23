# Brief 2479b: the rest of the index answers

Task #2479, continues `2479-index-answers.md` in the same worktree. The first part is committed. The acceptance is that an answer does not depend on an index, so the following belongs to the task.

1. **Rows without the field and nulls in `ORDER BY`.** A page from the sorted index drops rows that lack the field and puts nulls first; a scan keeps them and puts them last. Establish the scan's order for both directions, nulls and absent fields, and mixed types where a scan has a defined order. The index may serve a page only where it gives the same rows in the same order: skip the null segment and fall back to the scan when the walk ends before the limit is filled, or whatever is simplest and exact. The same for keyset pages (a cursor must not lose rows when it crosses from one plan to the other) and for `min`/`max` over nulls. A table proven to hold the field in every row keeps the fast path.
2. **Phantoms of a serializable transaction.** `lookup_range_tx` and the planner's predicate tracking record only the interval of the bound's own type. `x > 1.5` then misses a concurrent insert of an integer. Record every range that is read (`value_ranges`), and check the write side: how a writer's key is matched with recorded intervals, for a fallback to a scan too. The number of recorded intervals stays small and bounded.
3. Bring the order, null and absent-field cases into the parity test, and a test with two transactions for item 2 in both isolation levels where it matters.

No new key format, no wire change. If a case has no defined scan order, say so in `KNOWN_LIMITATIONS.md` and leave it.

The policy, the git ban, the repository rules and the form of the report are those of `2479-index-answers.md`.
