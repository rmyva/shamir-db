# Brief 2477b: a replica never mixes tables or dictionaries

Task #2477, points 1, 11 and 18. Agent type: `sh`. Worktree: `replication-identity`, at the head of `next-landing`; table identity (WAL version 5, `WalOpV2::TableIncarnation`) and the journal holds are merged there.

1. **Data of a dropped table on a follower.** The replication journal names a table by its name, and creating or dropping a table is not replicated. A follower that has not yet read the changes of a dropped table applies them to its own table of the same name. Carry which table an event belongs to (the source already knows the incarnation when it commits), and decide what the follower does when the incarnation changes: it must not mix the rows of two tables, and the operator must see what happened and how to go on. An older source or follower sends or knows no incarnation: keep today's behaviour with it, documented, without a break in either direction. Registered wire numbers are append-only.
2. **Records named by the cached dictionary.** Replication pull records are named by whatever dictionary the client cache holds. If the repository was replaced in between, a wrong name can be shown or stored. Tie the reply to the dictionary it was written under, as reads do since task #2453.
3. **Identity read on the source.** Every pull and hello reads the source's repository identity through a call that takes the write permit and flushes (`repl_handler.rs`, `meta/repo_identity.rs`). A read that finds a stored identity needs neither. The source must still notice a changed identity.

Tests: source and follower over the real transport as the existing replication suites do it, old forms on both sides included. All clients that read replication records (Rust, TypeScript, Node, shell), the protocol pages, guides 08 and 09, `CHANGELOG.md`.

Sibling lanes: `drop-removes-data` (drop, backup, restore), `migration-history`, `client-parity`, `named-removal` (server preflight), `shlang-strings`. Do not touch their subject.


## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

