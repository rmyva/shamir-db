# Brief 2492: a follower survives what is not its end

Task #2489. Agent type: `sm`. Worktree: `repl-2492`, branch of the same name, cut from `landing-6`.

Found by an independent review, by reading. `R` is `crates/server/shamir-sync/src/sync/replication`, `RS` its neighbour `replication_seed`. Check each, then repair it:

1. **High. One ordinary schema rule on the leader stops every follower.** A `default`, `auto_now`, `auto_now_add`, `foreign_key`, `scalar` or `transform` rule cannot travel in a seed; the same function also computes the live schema digest of every Hello and Pull (`R/transport/seed/fence.rs`, `RS/export/schema_as_names.rs`, `repl_handler.rs`). The refusal belongs to the export of a seed. The digest covers such rules in a stable form, so that a seeded follower still notices a change of schema; an unseeded follower is not concerned. One repository that cannot answer must not make the Hello of the others fail. Say what a digest change means for followers that were seeded before the update.
2. **High. Any error reply to a Hello is terminal** (`R/identity_fence/greeting.rs`, `checks.rs`, `R/supervisor/start.rs`). A passing error (`Internal`, a transport error, a right not granted yet) is retried with back-off and shown in the status, like the error replies of a Pull; only a proven difference of identity, lineage or schema ends in `resync_required`. Go through every error code and say which class it belongs to; the same for a Hello that does not list the repository.
3. **High. The production follower never reconnects** (`R/transport/prod_factory.rs`): the wire source keeps a closed client for good. After a lost connection the next request opens a new session, with back-off, checks the pin and the identity again, and asks for a Hello before it pulls.
4. **Low. One of several targets of a subscription can stop in silence** (`R/supervisor/handle.rs`, `start.rs`, `R/transport/seed/terminal.rs`): the state shows it and the target is started again.
5. **Low. A healthy idle follower reports a stall** (`loop_body.rs`): a successful pull that is caught up resets the count of failures.
6. **Low. The wrong leader version is reported** when a later event of a batch is rejected (`loop_body.rs`).
7. **Low. A configured pin is compared only after the login** (`prod_factory.rs`): with a pin configured the client gets it before it proves the password, as `trusted_pin` does elsewhere.

Tests with the in-process source and with the real wire source for 1 to 3 (a leader that restarts, a leader whose Hello fails once, a leader with each of the rules), written for the CI. Documentation: the replication guide, `KNOWN_LIMITATIONS.md`, `CHANGELOG.md`.

Your files: `crates/server/shamir-sync/**`, `crates/server/shamir-server/src/engine/db_handler/handlers/repl_handler.rs` and its tests, replication tests of `shamir-server` and `shamir-e2e`, documentation. If a fix needs the client crate, describe it exactly (other agents work there).

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

