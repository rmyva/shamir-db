# Brief 2479e: what the review of the index answers found

Task #2479. Agent type: `sm`. Worktree: `index-answers`. An independent reviewer read the change and found the following by reading; check each, then repair it. `sorted/` is `crates/index/shamir-index/src/base_index/sorted_index_manager/`.

1. **One order of equal values (high).** A `DESC LIMIT` page from the index gives ties by ascending record id (`lookup_page_in_scan_order`), the keyset `After` page that follows takes them by descending id: with ids `a < b < c` of one value, `LIMIT 2` answers `a, b` and the next page `a`; `c` is lost. The fallback keyset scans and the transaction's differ from the first page of a scan in the same way.
   **Rule for every path:** ties go by record id in the direction of the last `ORDER BY` item, ascending for `ASC` and descending for `DESC`. It holds for the index walk, the keyset seek, the scans (stable sort, top-K, keyset, transaction, as-of), server cursors and their first page. Rows without a value follow it, too. Where a scan yields rows in another order than by id, the id is the tie-breaker of the sort. Nobody may depend on another order; tests that pin one change with a reason.
2. **A descending walk reads the whole run of equal values before its first row (medium)** (`sorted/scan/ordered.rs`, `buffered`, `run`). With the rule above the reverse walk is natural again and stops at `k`; remove the buffering.
3. **`RENAME INDEX` onto the name of a dropped index inherits its row proof (high)** (`sorted/ddl.rs`). `DROP` removes the entry, and a rename leaves under the new name what the old one had, nothing included. Look for other per-index state that survives a drop (`last_mutation_version` and the like).
4. **`doctor repair` registers an index again and resets the proof to `since: 0` (low)** without moving the as-of gate (`table_manager/diagnostics/doctor.rs`). The proof of a re-registered index starts at the current version or is counted.
5. **A large integer and a float that are equal only after rounding (low)** order exactly in the index (`compare_keys`) and through `f64` in a sort (`QvSortKey`, `compare_values`). Compare exactly in both; filters follow the same rule or the difference is stated.
6. **Sort keys of stored rows against projected rows when a row is corrupt (low)** (`finalize_qvs`): one key per projected row, whatever is skipped.

Decimals in a column (another finding) are no case: a record holds a decimal as text. Confirm this for every write path in one paragraph of the report; if one stores a decimal, say which.

Tests: the page sequences of 1 for every pair of paths (index, scan, transaction, as-of, cursor), both directions, ties across page borders, rows without a value; 3 with the sequence above; 4 to 6 where they are decided. Update `KNOWN_LIMITATIONS.md` and the section of #2479 in `CHANGELOG.md` (the order of ties is documented once, in the guide where `ORDER BY` is described).

No new key format, no wire change.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `index-answers`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

