# Brief 2477a: stored schema migrations stay valid

Task #2477, points 2, 16 and 17. Agent type: `sh`. Worktree: `migration-history`, at the head of `next-landing`; the lane `leftovers` (old named journal rows load again, `system_store/catalogue/schema_migrations/event.rs`) is merged there.

1. **Checksums of applied migrations.** From reading: the numeric conversion changed the tags of the canonical checksum for string, binary and list schema defaults (5, 4, 6 became 6, 7, 8). A migration applied before, with such a default, would be refused as "does not match stored ordinal/checksum", and a user could not migrate further. Prove or refute it on bytes of the old form: take the old encoder from git history (before the numeric field id change, pull request 714 in `master`) as a frozen vector, do not reconstruct it from memory. If it is real, the checksum of an old migration must verify and a migration file unchanged since then must be accepted. New checksums stay as the pinned vectors have them: recognise the old form, do not change the new one, and never accept a really different body.
2. **Old rows with `foreign_key`, `unique` or `one_of`** load, but today's canonical form refuses those constraints, so their checksum cannot be verified. Give them the same treatment if point 1 has one; otherwise say what the user sees and document it.
3. **A migration that renames a table another table references** is refused only while it runs. That leaves the journal in doubt and the database fenced. `plan` and `apply` must refuse it before anything is journaled, with the existing typed error. Look for other operations of a migration that are refused only at run time although the plan could know it (drop of a referenced table, a foreign key without its index) and treat them in the same way.

Tests: each point first fails on today's code. Guide `07-operations.md` where a user sees it.

Sibling lanes: `drop-removes-data` (drop, backup, restore), `journal-holds` (replication), `shlang-strings`. Do not touch their subject.


## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

