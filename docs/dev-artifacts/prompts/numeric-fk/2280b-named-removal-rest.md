# Brief 2280b: the rest of the named removal

Task #2280. Agent type: `sh`. Worktree: `named-removal`, at the head of `next-landing`: your lane is merged, and so are lanes your exemption list has not seen (migration history with the frozen named journal rows, journal holds, table identity, drop records, client changes, language).

1. Run your scanner copy over the merged tree. New named reads of stored data get an exact exemption with their contract; anything else is removed. Look for uses of what you deleted in the merged code (`BodyCodec`, the old `encode_reply` and `decode_db_request` signatures, `ShamirDbHandler::execute`), tests included.
2. Delete `AdminReplyCodec`: both variants behave the same. The `reply_carrier` module goes with it if nothing in production uses it.
3. Replace the in-memory round trips behind the nine exempted rows (`admin-view`, `catalogue-*`, `sync-*`) with direct conversions, as decision 7 of 2026-12-21 wants, and drop their exemptions. Where a stored form is read or written, the bytes stay the same: pin them with a test before the change.
4. The client's error text for a reply that is not numeric ("`kind` tag must be a string ...") says what is wrong, in Rust and TypeScript, with the tests that pin it.

Sibling lanes: `next-ci-fixes` (tests after the first full run), `client-parity`, `migration-history`, `replication-identity`, `shlang-strings`. Do not touch their subject.


## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

