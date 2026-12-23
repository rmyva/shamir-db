# Brief: client gaps: REST, keepalive, session places, refusal codes (task #2470)

Base: the NEXT landing (branch `auth-gaps-merge-2454`: retention, create_table schema, buffer configuration, scoped reads, engine windows), which is being compiled now. Sibling lanes work at the same time (offline-commands, seed-retention, table-publication, drop-removes-data, client-comfort): keep to your subject, and name every file you change outside it.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

## Goal

Tasks #2470, #2464, #2469, #2471 and the rest of #2453. All four clients (Rust, TypeScript, Node, shell) end up with the same abilities.

1. Rust REST: one call that returns named rows (`RestSession::execute_named`); cached dictionaries are discarded after a batch that drops, renames or creates a repository or database, as `Client::execute` does.
2. Keepalive: an idle session that only holds subscriptions is disconnected after the idle limit. Clients send `Ping` by themselves well before it, can switch it off, and never keep a process alive because of it. Real-server test with the `age_sessions` seam.
3. Session places: `close()` of a client that does not intend to resume gives its place back (it keeps one of 16 per user for 60 s today). Do NOT change the server's eviction rule: that waits for the owner. A throttled or refused login names the rate and session limits in its error, not "another handshake version".
4. Refusal codes: every refusal label the server can produce has a deliberate wire code. Without one today: `rename_index_failed`, `cross_family_collision`, `repository_replaced`, `gateway_op_disallowed`, `invalid_username`, `tx_already_open`, `tx_wrong_db`, `unknown_repo_scope` (with the repository), `buffer_config_no_effect` and more. New codes go into the dictionary with vectors, the action tables of all clients and the protocol page; a test fails on a label without a decision.
5. TypeScript retries a transaction aborted with `dictionary_mismatch` as Rust does; field ids inside write refusals are named by the declared dictionary only.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
