# Brief 2270: the TypeScript client in a real browser against a real server

Task #2270. Agent type: `sh`. Worktree: `ts-live-browser`, at the head of `next-landing`.

Until now the browser entry of `@shamir/client` has only been tested in Node with a fake platform. Prove it in a real browser over WSS, in CI.

1. **Scenarios:** login with a password; generation of a login key in the browser, stored in IndexedDB as a non-extractable WebCrypto key, enrolment of it; a new page (nothing in memory) logs in with the stored key; reconnect after the socket was cut; a query by field names, a subscription push; the REST client; logout. The default Origin (`location.origin`) is accepted when the server allows it and refused when it does not. A wrong server pin is refused.
2. **No new dependency.** The runners bring Chrome (and Edge on Windows): start it headless and drive it over the DevTools protocol with the WebSocket of Node 22, in a small helper of our own. If that turns out not to work, stop and say why before you add a package. The page is served by a local HTTPS server with the test certificate; how the browser is made to trust it must not switch off the checks under test (the pin of the server key is ours, not TLS).
3. **Where it runs:** beside the live TypeScript lane (`.github/actions`, jobs `ts-e2e` and the nightly workflow), with the same live-evidence contract: a run that executed no test or skipped one is red. Reuse the server fixtures of the live suites. Keep `edges.toml`, the merge gate and their Python tests consistent.
4. What fails in the client because it never ran in a browser gets fixed, with a unit test where one can show it.
5. `CLIENT_BROWSER.md` shows an example that is taken from the tested page.

Sibling lanes: `client-parity` (clients: deadlines, helpers, `client-matrix.md`), `next-ci-fixes`, `migration-history`, `replication-identity`, `drop-removes-data`. Do not touch their subject.


## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

