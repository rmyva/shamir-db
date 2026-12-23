# Brief 2479: the answer does not depend on an index

Task #2479. Agent type: `sm`. Worktree: `index-answers`, at the head of `landing-3`. The work goes into the landing after it.

1. **`count(*)` with `IN [x, x]`** on an indexed field counts the matches of `x` twice (`shamir-engine-table/src/read/execution/dispatch.rs`, near line 553). Members that are equal under the one equality rule (`1` and `1.0`, a large integer and its text) count once, too. Check every other user of the lookup sets of an `IN`: read, update, delete, `count`, `exists`, joins, foreign keys.
2. **A sorted index keeps all integers before all floats.** A float bound (`x > 1.5`, `between`, keyset paging, `ORDER BY` with a limit) then misses or misplaces integers that a scan finds. Establish first what a scan answers and what the documentation promises (`NUMERIC_WIRE_SEMANTICS.md`, `KNOWN_LIMITATIONS.md`); the index has to answer the same. Prefer planning several ranges, or a scan where no range is right, over a new key format. If only a new key format is right, do not build it: report what it needs (old indexes, replication, backups).

First write one test that runs the same filters, orders and counts with no index, a hash index, a unique index and a sorted index over integers, floats, integers above `i64::MAX`, texts of digits, nulls and absent fields, and compares the answers. It shows what is wrong; repair what it shows about numbers and counts, report the rest.

No wire change. Sibling lanes: none in these files; `next-ci-fixes` works on the clients.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `landing-3`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

