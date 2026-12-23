# Brief 2445d: the Node client has every call of the TypeScript client

Task #2445. Agent type: `sh`. Worktree: `client-parity`, at the head of `next-landing`. Continues `2445c-last-differences.md`.

1. **Calls missing in Node:** `changesSince` (with `incarnations`), `resolvePrincipal`, `signOp`, the backup and export calls, and anything else a comparison of the public methods shows. Compare mechanically: list the public methods and properties of the TypeScript client, REST session, transaction, cursor and subscription, and of their Node counterparts; write the comparison as a test that reads both type declarations and fails on a difference that is not in a short list with a reason. Reuse `operations.js` and the numeric executor; no second implementation of a protocol step.
2. **Error class names.** Node keeps its names and also exports the TypeScript names for the same conditions (for example `ConnectionLostError` for `ConnectionClosedError`), so `instanceof` works with either. The comparison test covers the exported classes too.
3. **Rust:** the same comparison by hand, once: a table in the report of what TypeScript offers and Rust does not. Add what is an ability (not a convenience of the language).
4. `client-matrix.md`, `node-client.md`, `wrapper.d.ts`, `CHANGELOG.md`; live cases in `tests/e2e/tests/26-node-parity.test.js`.

Sibling lanes: `replication-identity` (subscription frames), `migration-history` (schema rule literals), `drop-removes-data`, `repo-buffer`. Do not touch their subject.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

