# Brief 2473c: a backup taken after DROP or RENAME of a table restores

Task #2473, part of landing #2476. Agent type: `sh`. Worktree: `drop-removes-data`. Your last change is committed and the head of `next-landing` is merged in, with WAL version 5 (`WalOpV2::TableIncarnation`, `RepoCore::replaced_tables`, `crates/engine/shamir-engine-tx/src/recovery/staged_incarnations.rs`). The merge does not compile yet: `op_token` in `replay_to/scope.rs` needs an arm for the new operation. Look also for other exhaustive matches on `WalOpV2` and for both sides of the merge in `replay_to/{api,scope}.rs`.

1. **High, in master too.** Create `t`, insert, drop or rename `t`, then take an online backup: the journal still holds entries of the old name and restore refuses with `MissingTableRoute`. The drop is covered by your record; rename is not.
2. Use the incarnation where the entry has one: an operation belongs to the table whose store id it records, whatever version it has. Your version bound stays for entries that record none (version 4, tables without a store id). A rename records the old name with its store id the way a drop does, before the catalogue changes; an interrupted rename must not make replay skip rows that are still wanted.
3. The rename copies rows to new stores. The review could not rule out that a commit which is in the journal but not yet applied is lost by the copy. Prove or refute it with a test on the live path; if it is real, fix it (drain before the copy, or carry the entries over).
4. Your open points 6.2 and 6.4: with incarnations 6.2 should be gone, check it. For 6.4, clear the records of a repository when it is dropped, wherever its directory is.
5. Tests with the real backup and restore: rename then backup; rename, create again under the old name, backup; the same with an entry of version 4; rename interrupted before and after its catalogue row.

Sibling lanes: `journal-holds`, `migration-history`, `shlang-strings`. Do not touch their subject.


## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

