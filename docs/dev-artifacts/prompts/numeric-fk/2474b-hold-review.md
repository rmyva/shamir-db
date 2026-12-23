# Brief 2474b: findings of the security review on journal holds

Task #2474, part of landing #2476. Agent type: `sh`. Worktree: `journal-holds`, moved to the head of `next-landing` with your lane merged.

1. **Medium.** One replicator account can fill all 64 holds with follower ids of its choice; the next export then fails, and honest new followers get no hold. An in-memory follower in a crash loop does it by accident. Allow a few holds per account (a named constant, documented) and do not count follower holds against an export.
2. **Low.** `track` gets the certified gap read before the hold lock (`repo_instance/lifecycle/seed_backing_impl.rs`), so a hold can be taken for versions just certified away. Read it under the lock.
3. **Low.** A seeded pull without a follower id takes a hold shared by the whole account, against the guide. Require an id on both branches.
4. **Low, performance.** The follower loop calls `repo_identity()` before every pull, which takes the write permit and flushes. Read it once per loop run.
5. A reactive delivery batch of a subscription: can it cancel a hold without the audit entry? The review did not check. Close it if so.

A test for each that fails today. Guide and `CHANGELOG.md` where the limit is described.


## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

