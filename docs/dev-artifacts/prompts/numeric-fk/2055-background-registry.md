# Brief 2055: shutdown proves the end of background work

Task #2055. Agent type: `sh`. Worktree: `background-registry`.

## Goal

When the server reports an orderly stop, no job it started is still running, or the report names the jobs that are. Today some work outlives `ShutdownOwner` without a trace.

## Findings to verify first

1. `derive_scram_record_gated` and `derive_scram_record` (`crates/server/shamir-server-security/src/security/user_directory/derive_scram_record.rs`): dropping the future detaches the `spawn_blocking` job. Nothing at shutdown knows about it.
2. The manual backup thread (`crates/server/shamir-server/src/boot/config/diagnostics/backup_online/registry/core.rs`, `online-backup`): the `JoinHandle` is dropped; only scheduled runs are awaited through `ScheduledRunSignals`.
3. The REST listener (`crates/net/shamir-transport-http/src/server.rs`): after the drain deadline connection tasks are aborted. Check whether blocking work started by a request survives the abort unseen.
4. Other detached work: `engine/db_handler/repo_admin/activity/cancel.rs`, `engine/db_handler/cursor_handlers/fetch.rs`, `engine/db_handler/handler/commit_cleanup.rs`, the `spawn_blocking` writes in `handlers/admin.rs` and `handlers/guards/auth_keys.rs`. State for each whether shutdown already waits for it and how.

## Work

1. A short design note, `docs/dev-artifacts/design/background-work-registry.md`: the table of all jobs with owner, end condition and what happens at shutdown; then the chosen mechanism. Prefer the smallest thing that gives the proof, extend what `ShutdownOwner` already has, and do not replace joins that already work.
2. Implement it: a registry of running jobs (lock-free or a counter with a notification, no lock on a request path), one guard per job released only when the job itself ends, a bounded wait inside the existing shutdown deadline, and a typed settled or unsettled outcome naming the kinds of jobs left. `ShutdownOwner` consumes it exactly as its other unsettled outcomes: an unsettled job must not let the data directory lock be released or a clean stop be reported.
3. At shutdown a running manual backup is cancelled first, then awaited, as a scheduled one is. New jobs are refused once shutdown began.
4. No secret, password or user name in a job description or a log line.
5. Tests, at least: a derivation whose future was dropped keeps shutdown waiting until it ends; a manual backup is cancelled and joined; a job that outlasts the deadline gives the unsettled outcome with its kind; a job that panics still releases its guard; a start after shutdown began is refused. Synchronise with channels, never with sleeps.

## Limits

Sibling lane `drop-removes-data` edits `backup_online/adapter`, and `client-comfort` edits the clients, `shamir-query-types` and `db_handler/repo_admin/support/wire_faults.rs`. Do not touch those files. No wire format change.


## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: the NEXT landing (branch `next-landing`: retention, create_table schema, buffer configuration, scoped reads, engine windows, seed retention, offline commands, table publication), which is being compiled now. Sibling lanes work at the same time (drop-removes-data, client-comfort): keep to your subject, and name every file you change outside it.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

