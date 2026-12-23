# Brief 2499: client defects, third round

Task #2487. Agent type: `sm`. Worktree: `clients-2499`, branch of the same name, cut from `landing-6`.

An independent review of `54f94d28d` and `40783cc70` found the points below, by reading. Check each; if one is wrong, say so and leave the code alone.

1. **High, regression.** A fractional `oversample` (`f32` on the server) is refused by TypeScript and Node: `lower-filter.ts` handles it with the integers `limit`, `k`, `ef_search`. Give it its own finite-number case; test with 1.5. Look for other members that are floats on the server and integers in the lowering.
2. **Medium, plausible.** `client.close()` and `logout` of the Rust client send `logout` before they publish `LocalClose`; the server may close first, and the reader then publishes `PeerEof`, so a Node `client.subscribe` loop rejects and Rust reports the wrong cause. Settle it from the server's and the client's code. If it can happen, record the caller's intention before anything is sent.
3. `handle.on()` in `subscription-handle.ts` swallows what the handler throws: catch the error of the iteration only.
4. `litU64` above `i64::MAX` in a written value is stored as a string. It must be stored exactly, as `bigint` is, or be refused.
5. Node `runLive` rejects when the client is closed between the batch reply and the registration of the handle, although the batch ran; TypeScript returns a handle that ends quietly. Make them equal.
6. A non-finite float in an updated referenced field: `apply_fk_update_plan` runs before the parent is refused and the cascade copies the value unchecked. Refuse before the cascade stages anything. Find out whether an interactive transaction stays usable after a failed batch, and say so.
7. `write/finite.rs` does not look at call parameters (`BatchOp::Call`, `DeliverMode::Call`). TypeScript and Node refuse them; do the same.
8. Tests missing: insert with a default or transform that yields a non-finite float, a computed value, `on_conflict` update.

Your files: `crates/client/**`, `crates/query/shamir-query-builder/**`, the write path of `crates/engine/shamir-engine-table` and the foreign-key step of point 6, tests, documentation, `CHANGELOG.md` (section "Clients refuse what they would have lost in silence").

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: for each point what you found and changed with file and line, tests and why they fail without the change, what you could not verify.
