# Brief 2479f: second review of the index answers

Task #2479. Agent type: `sm`. Read only, in worktree `index-answers`. A first review found the change not ready; `29fb68942` repairs its findings (`2479e-review-fixes.md`). Read that commit in full and the code around it.

1. **Ties go by record id in the direction of the last `ORDER BY` item, on every path.** Look for a path that still orders otherwise: index walk, keyset seek, stable sort, top-K, transaction, as-of, history, paged reads, filtered and vector reads, server cursors in keyset and in offset mode, the first page of each, `NULLS FIRST/LAST`, several `ORDER BY` items, an `ORDER BY` on the record id itself, grouped rows. For each pair of paths that can serve consecutive pages, check a border inside a run of equal values.
2. **The row proof** after `DROP`, `RENAME`, `CREATE` of a used name, `doctor repair`, a failed `CREATE`, a restart.
3. **Exact comparison of large integers and floats**: ranges (`comparison_ranges`), filters, sort, equality. Any pair of operands where they disagree.
4. **`DISTINCT` with `ORDER BY`** after the change of order; memory of a large sort; record ids and versions that go out with the rows.
5. What the first review did not read: `read/dispatch/paged.rs`, history and vector reads, the keyset mode of the server cursors.

Report in English, one message: a verdict (ready, or not and why), then findings by severity with file and line, the concrete data and query, expected and actual answer, how sure you are, and whether this change brought it. No wishes and no style. Name what you did not read.

Change no file. No compilation, build or test run. No git command that changes the tree, the index or a branch. No sub-agents. Never kill a process.
