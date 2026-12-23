# Brief 2445c: the last differences between the clients, and dictionaries lost silently

Task #2445, with points 9 and 15 of #2477. Agent type: `sh`. Worktree: `client-parity`, at the head of `next-landing`. The owner's rule: every client has the same abilities; what is missing is added, not explained in a table.

1. **Node** (section "Оставшиеся различия клиентов" of `client-matrix.md`):
   a. `client.db(name)` with `tx(fn)` (begin, commit, rollback on a throw) and `runLive`, behaving as in TypeScript. Reuse the TypeScript facade over the Node transport if that works; do not write a second one.
   b. `AbortSignal` per call, as in TypeScript: the promise rejects at once with the same error and the same `unknownOutcome`, the reply is dropped when it comes, a signal aborted beforehand sends nothing.
   c. `request` of the REST session.
   d. `clientAction` on the error; `executeWithReceipts` and `reconcileReceipts` reachable from the Node package itself.
2. **Rust:** a read that lost its reply. The request is known when it is sent, so the error can say that it was repeatable: `is_outcome_unknown` is `false` and `is_retryable` follows TypeScript. Node then takes both from Rust and gives `retryable: true` for such a timeout.
3. **#2477 (9): hand-built DDL.** `RestSession::request` and `Client::request` with a hand-built DDL batch do not drop the dictionaries the DDL retires; `execute` does. Same rule for both paths in every client.
4. **#2477 (15): a dictionary lost silently.** Parts of a request (field rules in `create_table`, a `Delete` filter without `scoped`) still drop the declaration of their dictionary without an error, so the ids are read against another one or refused far away. Find every builder part that carries field ids, in Rust and TypeScript, and make it either carry its scope or refuse at build time.
5. Update `client-matrix.md` and the client guides; what remains different after this must be a property of the language, one line each. The live proof belongs in the existing live suites (`tests/e2e`, the TypeScript live tests, `shamir-e2e`): add the cases, CI runs them.

Sibling lanes: `ts-live-browser` (browser tests and `CLIENT_BROWSER.md`), `replication-identity` (subscriptions and `changes_since`: do not touch their frames), `migration-history` (`one_of` values in TypeScript schema builders), `drop-removes-data`, `export-rest`.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

