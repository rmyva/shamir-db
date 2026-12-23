# Brief 2481: a read answers what was asked, or refuses

Task #2481. Agent type: `sm`. Worktree: `read-shapes-2481`, branch of the same name, cut from `index-answers`.

A read must not drop a part of the query in silence. Known from reading code; check each:

1. **`Temporal::History`** (`read_history` in `crates/engine/shamir-engine-table/src/read/planning/read_temporal.rs`) orders by version only. `order_by` of the query is ignored; check `group_by`, aggregates, `DISTINCT`, pagination, `with_version`, `explain` and the row metadata, too.
2. **`ORDER BY` on a nested field of a group** (a path below a group key): said to sort wrongly or not at all.
3. **Keyset on a snapshot read** (`AsOf` and inside a transaction) combined with `DISTINCT`, groups, aggregates or `WHERE`: said to answer a wrong page.
4. **`DISTINCT` with `ORDER BY`** sorts the duplicates, too: memory only. Fix it if it is a small local change, else leave it and say why.

Goal: for every combination either the answer equals the one a plain scan gives after filter, group, distinct, order and page in the documented order, or the request is refused with a clear typed error, the way `with_version` with `GROUP BY` is. Prefer the answer when an existing helper gives it cheaply; prefer the refusal to a new mechanism. No new setting. A refusal is a breaking change: `CHANGELOG.md`, the guide where the clause is described, and the clients if they build or document the combination.

Your files: `crates/engine/shamir-engine-table/src/read/**`, `crates/engine/shamir-engine-query/src/query/read/**`, their tests, documentation. Not yours (another agent works there): `table_manager/**`, `crates/index/**`, `crates/engine/shamir-engine-tx/**`. If a fix needs them, describe it and leave it.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

