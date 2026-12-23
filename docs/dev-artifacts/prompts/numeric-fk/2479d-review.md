# Brief 2479d: independent review of the index answers

Task #2479. Agent type: `sm`. Read only, in worktree `index-answers`. The change: `4a4d5f1dd`, `dda5a4520` and the commit "a loaded index proves its rows once" (`git log --first-parent`). Briefs `2479*.md` say what was wanted; judge the code, not the briefs.

Try to break it:

1. **Ranges and order** (`shamir-types/src/core/sort_codec.rs`, `sorted_index_manager/scan/`): bounds between integers, unsigned integers, floats, negative zero, infinities, values at 2^53, 2^63 and 2^64, a text of digits; open bounds; descending walks; cursors that stop inside a run of equal values and across the integer and float segments. Compare with what the filter evaluation answers for the same operands.
2. **The row proof** (`inner.rs`, `prove_sorted_index_rows`): writers staged before the count and published after it, rollbacks, recovery and replication apply that write without planning, `DROP` and `RENAME INDEX`, a storage migration, as-of reads, a table without MVCC. Can the proof be held while a row has no value? Can the count wait for a writer that waits for the reader?
3. **Pages** (`read_ordered.rs`, `read_asof_seek.rs`, `scan.rs`): lost or repeated rows when consecutive pages come from different plans, when rows change in between, with stale postings, with `OFFSET`; server cursors.
4. **Phantoms**: every range that is read is recorded, also when the read falls back to a scan.
5. **`ORDER BY` an unselected field, `DISTINCT`, `min`/`max`**: each reading path sorts the same; row ids and versions stay with their rows.
6. **Cost**: a hot path that became linear, or holds writers, without being documented.

Report in English, one message: a verdict, then findings by severity with file and line, the concrete data and query that go wrong, expected and actual answer, and how sure you are. Say for each whether this change brought it. No wishes and no style. Name what you did not read.

Change no file. No compilation, build or test run. No git command that changes the tree, the index or a branch. No sub-agents. Never kill a process.
