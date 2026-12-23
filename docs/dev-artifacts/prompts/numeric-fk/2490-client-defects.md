# Brief 2490: eight defects of the TypeScript and Node clients

Task #2487. Agent type: `sm`. Worktree: `clients-2490`, branch of the same name, cut from `landing-6`.

Found by an independent review, by reading. `TS` is `crates/client/shamir-client-ts/src/core`. Check each, then repair it:

1. **High.** `subscribe(…, {incarnations: true})` is refused by our own lowering (`lowerSubscribeOp` in `TS/support/wire-dict/adapters/impl/c4d/bridge/lower-batch.ts`): builder and codec know the member, the lowering does not. Compare every member the builders can set with every lowering, not only this one.
2. **High.** A subscribe or unsubscribe whose result is not returned (`returnResult: false`, `returnOnly` without it, skipped by `when`) fails in the client after the server has run the whole batch, writes included (`deriveGrantExpectations` and the end of `decodeDbReply` in `db-bridge.ts`). The Rust client (`grant_reader.rs`) does it right.
3. **Medium.** A TypeScript subscription waits forever when the connection is lost or closed (`TS/client/api/channel.ts`, `TS/client/subscription-router.ts`). A closing by the caller (`close`, `logout`, unsubscribe) ends the iteration; a lost connection ends it with the error the pending requests get. Reconnecting clients and the Node package keep their behaviour; say what each does.
4. **Medium.** `insert` stores a rounded integer for `litU64` above 2^53 and accepts `NaN` and `Infinity`, which `update` refuses. One rule on every write and filter path: an integer that a caller gives exactly (`bigint`, `litU64`) goes out exactly; one that cannot be exact is refused before sending. `litU64` must work between 2^53 and `i64::MAX`.
5. **Medium.** Node: a refused `txExecute` does not mark the error `unknownOutcome` where the TypeScript client does (`shamir-client-node/js/operations.js`).
6. **Low.** The aliases `a` and `@a` in one batch, or one alias given twice, lose an operation in silence. Refuse the batch with a typed error that names the alias, in every client whose builder allows it. If somebody relies on replacing an operation by its alias (tests, guides), say so instead of breaking it.
7. **Low.** `bind` without `handle` in `subscribe()`, a delivery mode missing on one of several sources, and an extra member such as `path` beside `$param`, `$fn`, `$ref`, `$expr`, `$cond` or `$event` are ignored in silence. Refuse them.

For 3 to 7 look whether the Rust client and the shell have the same defect. Update `client-matrix.md` where behaviour becomes equal, and the client guides.

Your files: `crates/client/**`, `crates/query/shamir-query-builder/**`, tests, documentation. Not yours (another agent works there): `TS/support/dictionary/numeric/**`, `service-records.ts`, `crates/client/shamir-client/src/interner_cache/**`. If a fix needs them, describe it exactly.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

