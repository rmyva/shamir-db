# Brief 2477c: the catalogue after a rename, a crash and a drop

Task #2477, points 5, 6, 10, 12, 13 and 20. Agent type: `sh`. Worktree: `drop-removes-data`, at the head of `next-landing` with all your work merged.

1. (5) `RENAME TABLE` leaves the old stores on disk for ever. Remove them the way a drop does, once nothing uses them and no restore of the journal needs them; an interrupted rename keeps what it still needs.
2. (20) A crash in the middle of `RENAME REPO` or `RENAME DATABASE` can leave rows under the old name. Start-up finishes or undoes it, without a guess about rows that are wanted.
3. (6) A repository row without its database stops the start of the server. The operator needs a server that starts, a clear report, and a way to repair; an existing test requires today's refusal, so decide with care what must never be opened silently.
4. (10) `DROP TABLE` while a publication names the table: refuse it like the drop of a database or repository. Look at `RENAME TABLE` too.
5. (12) The refusal of a drop or rename lists publications, profiles and subscriptions by name to a database owner who may not list them. Give the names only to a caller with that right; the others learn that something holds it and whom to ask. In master too, for subscriptions.
6. (13) Tables without a store id apply journal entries by name. Give such a table an id at start or at its next change if that is safe with old files and backups; otherwise document who is affected and how to get rid of it.

Sibling lanes: `migration-history` changes the backup gate at this time (`reclaimer.rs`, `reclaim/facade.rs`, `admin_schema.rs`, the guide on backups): keep your edits there small. `next-ci-fixes`, `named-removal`, `client-parity`, `replication-identity`, `shlang-strings`: do not touch their subject.


## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

