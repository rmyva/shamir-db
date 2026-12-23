# Brief 2484: review of landing 5

Tasks #2481 and #2482. Agent type: `sm`. Read only, in worktree `index-life-2482`, branch `landing-5`. Range: `git diff 8aec09543..8dbf9defe` (without `docs/dev-artifacts`). You had no part in this work. The briefs `2481-read-shapes.md` and `2482-index-life.md` say what was wanted; judge the code, not the reports.

Questions:

1. **Refusals.** Is there a request that worked and was right before, and is refused now: grouped `ORDER BY`, keyset, `HAVING`, `computed`, a filter target, `$cond`, `$ref`, a cursor, a call or subscription, requests that the Rust, TypeScript, Node and shell clients or the `shamir` language build themselves? Is there an entry point (interactive transaction, stored procedure, WASM gateway, REST, subscription, schema default, row filter, foreign-key action) where a filter that no row can answer still reaches a write or a scan?
2. **Vector reads.** Ready index, building index, index dropped in between, empty result, inside each isolation level, with the new locks of pessimistic reads: right rows, no deadlock, no lock left out.
3. **Rebuild of an index.** Every failure and stop between two steps of `doctor repair`, `begin_rebuild`, `rebuild_unique_index`, `begin_rekey`/`finish_rekey`: is a definition lost, does a partial index answer after a restart, can a name stay blocked for good in a running process, is uniqueness broken, does a writer or a reader wait without end? Row proof, posting cache and generation counters afterwards.
4. **A planned index** (`PlannedIndex`, `lookup_planned`, `is_current`): every lookup that uses an index found earlier, foreign keys and `on_conflict` in particular. An answer read before the change of the index and checked after it: right or not? An error for "index is draining" that reaches the user instead of a scan, the as-of keyset in `read_temporal.rs` among them.
5. **The floor after a restart** (`restart_floor`): can an as-of read still use a sorted index for a version it does not know, or never use it again?
6. **Cost.** Work added to every read, write or batch entry on the hot path: allocations, clones of a query, scans of definitions.
7. **Tests** that cannot fail, or no longer test what their name says.

Report in English, one message: a verdict (ready, or not and why), then findings by severity with file and line, the concrete data and request, expected and actual answer, how sure you are, and whether this change brought it. No wishes and no style. Name what you did not read.

Change no file. No compilation, build or test run. No git command that changes the tree, the index or a branch. No sub-agents. Never kill a process.
