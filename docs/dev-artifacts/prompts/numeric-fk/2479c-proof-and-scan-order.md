# Brief 2479c: the fast path after a restart, and three wrong answers of a scan

Task #2479, last part. Agent type: `sm`. Worktree: `index-answers`; `4a4d5f1dd` and the commit before this brief are the first two parts. Read `KNOWN_LIMITATIONS.md` (the four entries about sorted indexes, orders and keyset reads) and `read/planning/read_ordered.rs` first.

1. **`ORDER BY x DESC LIMIT k` must not scan the table after a restart.** `SortedIndexManager::holds_every_row` is a proof kept in memory for indexes created since the start; a loaded index is unproven, so this most common page scans until the index is created again. Obtain the proof for a loaded index:
   1. at once where a schema rule already proves the field present and not null in every row (`keyset_safe`), as long as that rule stands;
   2. otherwise once, lazily or at open, by counting: the index holds as many non-null entries as the table holds records. The count must be sound against writers that planned a row before the count and publish it after (the exact record counter already drains writers, see `settle_count`); a row that takes the proof away while the count runs wins.
   3. A disproof is remembered, so that a table with nulls is not counted again on every page. Say when it is given another chance, if ever.
   4. While a table has rows without a value, a descending page still should not read the table if that is cheap to avoid: decide and say what you chose.
   5. The same proof serves a short last page of a keyset walk or a server cursor.
2. **A scan's `ORDER BY` on a field that `select` omits does not sort.** It must sort by the stored field.
3. **`min` and `max` over a field with nulls** answer null or a value depending on which row a scan meets first. They ignore nulls and absent fields; null only if no row has a value. Groups too, and the index path the same.
4. **An as-of keyset read without a usable sorted index returns page one.** It now can scan the snapshot (`KeysetSource::AsOf`). A spike test pins the old answer: change it with a reason. Server cursors must still work and must not page twice.

`KNOWN_LIMITATIONS.md` loses what is repaired; `CHANGELOG.md` gets one section for the whole task #2479. Extend the parity test. No new key format, no wire change.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `index-answers`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

