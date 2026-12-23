# Brief 2445b: the open ends of client parity

Task #2445. Agent type: `sh`. Worktree: `client-parity`, at the head of `next-landing` with your lane merged. Your three open questions are answered:

1. **Handshake deadline:** a finite default of 30 s in every client, 0 means none, local IPC included; the option structs may change (nothing is released yet).
2. **Long operations.** With the 35 s default an index build or a schema migration ends for the caller with an unknown outcome while it runs on. Give the calls that are known to be long (index build and rebuild, schema activation, migration apply, purge, backup start if it blocks) a way that does not surprise: no default deadline for them, or a wait that polls the status the server already offers. One rule in all clients, documented; an explicit deadline of the caller always wins.
3. **Helpers:** Node gets `isVersionConflict` and `isOutcomeUnknown` with the TypeScript meaning; Rust gets the same questions on its error type if they are missing. The identity error carries the same `reason` in all three.
4. Then read `client-matrix.md` once more: every difference left between the clients is either closed or stated there with its reason.

Sibling lanes: `next-ci-fixes`, `named-removal`, `migration-history`, `replication-identity`, `shlang-strings`. Do not touch their subject.


## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

