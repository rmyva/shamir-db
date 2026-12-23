# Brief 2445: the clients behave alike and the documents say what is true

Task #2445. Agent type: `sh`. Worktree: `client-parity`, at the head of `next-landing`. Rule of the owner (#2439): every client (Rust, TypeScript, Node, shell where a person needs it) offers the same capabilities; add what is missing, do not ask.

An earlier audit gave the list below; line numbers have moved and parts were fixed since (keepalive, `close`, refusal codes, REST by name, journal holds). Check each against the code first.

1. **Documents with wrong statements about clients:** `KNOWN_LIMITATIONS.md` (near 1459 and 1472), `guide/02-durability.md` (264-276), `03-storage.md` (258), `05-functions.md` (590), `07-operations.md` (1167-1171), `OPTIMISTIC_CONCURRENCY.md` (123, 132), `CLIENT_BROWSER.md` (230-241, an invented interface), `node-client.md` (29-49), `wrapper.d.ts` (229). Then read `client-matrix.md` row by row against the code.
2. **Behaviour to unify:** the default request timeout (TypeScript 35 s, Rust and Node unbounded, and 0 means opposite things); a commit answered `aborted` (Rust returns an error, TypeScript resolves); the errors of an identity rotation. Choose one rule for each, the safer one, say why, and apply it in all clients. A changed default is breaking: `CHANGELOG.md`.
3. **Tests against a real server** for what no client test covers yet: take the capability list from `client-matrix.md`, list the rows without a live test per client, and add them in the existing live suites (`crates/devtools/shamir-e2e`, the TypeScript live suite, `tests/e2e` for Node), reusing their server fixtures. A live test logs out, or it takes one of the 16 session places.

`tsc` and `vitest` without a server are allowed as the policy says; live suites run in CI only.

Sibling lanes: `named-removal` (server wire preflight, `BodyCodec`), `drop-removes-data`, `migration-history`, `shlang-strings`. Do not touch their subject.


## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

