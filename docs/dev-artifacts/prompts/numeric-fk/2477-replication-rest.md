# Brief 2477d: table identity in the seed, in changes and in subscriptions

Task #2477. Agent type: `sh`. Worktree: `replication-identity`, at the head of `next-landing` with your lane merged. Your open questions are answered:

1. **Seed artifact.** Put the source incarnation of every table into the seed, so that a freshly installed replica notices a table replaced before its first pull. Nothing is released, so the artifact may get a new version; an installer refuses an unknown newer version with a clear text, and a new installer still reads the old one, with today's documented gap. Look at `replication-seed-verify` and at an interrupted install that resumes.
2. **An upgraded replica** that has recorded nothing yet: let it record what it follows at its first contact, if the source can tell (hello, or the first pull reply), so that the gap closes without waiting for a change of the table.
3. **`changes_since` and subscriptions** identify a table by its name only. A consumer that follows a table across a drop and a new create under the name must be able to notice: carry the incarnation there too, optional for old peers, in every client that shows these events (Rust, TypeScript, Node, shell). A subscription on a replaced table: say what happens today and whether it should end.
4. Guide 08 still says that events carry no binding of field names; correct it.
5. Search the merged tree for constructions of `ReplicatedEvent`, `ReplicatedRecordChange` and `ChangelogEvent` in lanes that did not know your new members; they would not compile.

Sibling lanes: `next-ci-fixes`, `named-removal`, `client-parity` (clients: deadlines, helpers), `migration-history`, `drop-removes-data` (catalogue). Do not touch their subject.


## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

