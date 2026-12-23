# Brief 2445e: own signer and resumed session in the Rust and Node clients

Task #2445. Agent type: `sm`. Worktree: `client-parity`, base `landing-3`. Continues `2445d-node-methods.md`. This closes the last difference in abilities between the clients; the TypeScript client has both already and is the model.

1. **Own signer.** Rust and Node accept an async signer for the credential key next to the 32-byte seed, for every transport and for every path that logs in again.
   1. In Node the caller passes a function that returns a promise of the signature.
   2. An error of the signer reaches the caller as its cause. A signer that never answers is bounded by the handshake deadline.
   3. The library verifies the signature against the public key before it sends it.
   4. The signed bytes do not change. The constructor from a seed keeps working.
2. **Resumed session.** Rust and Node export the session state, disconnect, and resume later, as `reconnectState` does in TypeScript.
   1. The state never prints secrets (`Debug`, errors, `toString`, JSON), and is zeroed on drop in Rust.
   2. It works once per generation; a used or older state is refused, and so is any state after logout.
   3. Read how TypeScript and the server treat a generation first; do not invent another rule.
3. **Comparison.** `node-surface.test.ts` loses its two accepted differences. Update `client-matrix.md`, `node-client.md`, `rust-client.md`, `wrapper.d.ts` and `CHANGELOG.md`.
4. **Tests.** Unit tests for signer error, silence, wrong signature, wrong key, used state and state after logout; live cases in `shamir-e2e` and `tests/e2e/tests/26-node-parity.test.js` for each transport the clients have.

Boundaries: no server change and no change of a wire byte. If either seems needed, stop and report. The report names every place where a secret is copied and how long each copy lives.

Sibling lanes: `migration-history` (stored values), `drop-removes-data` (interrupted changes, also edits `errors.ts`), `next-ci-fixes`. Do not touch their subject.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `landing-3`. Name every file you change outside your subject.

