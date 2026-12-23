# Brief: SESSION-CUT (task #2456) - a revocation ends connections, transactions and cursors at once

`docs/dev-artifacts/design/auth-key-session.md` (row Revocation) requires that a password change, a key revocation, a change of role or privileges, disabling or deleting a user and an emergency change fence the affected families and cancel sockets and subscriptions. Today `end_sessions_of` and `revoke_by_user` revoke the families and remove the session rows, but the sockets stay open and open transactions and cursors live on until an idle reaper. Logout and kick (task #2433, in your base) have the right mechanism: `end_session` in `crates/server/shamir-server/src/engine/db_handler/handlers/guards/identity_admin/session_end.rs` and `SessionFamilyStore::end_family`.

## Goal

1. One way to end sessions, used by every revocation: password change (with the choice what happens to the login keys), revocation of a key (only the families of that key, unless the design says otherwise), superuser and replicator changes, role and group changes that remove rights, disabling and deleting a user, quarantine, and offline changes that a running server can notice. List every place that revokes today and what it leaves behind.
2. The caller of the change still receives its answer, also when its own session ends with it. What was committed stays; what was open is rolled back; a request that is running gets the same grace as with logout.
3. No revocation blocks an async thread or holds a lock across the end of the sessions; ending many sessions is bounded and does not scan all sessions of the server for one user.
4. Races: a login, reconnect, new transaction, cursor or subscription during the revocation leaves nothing behind.
5. Tests over a real server for every kind of revocation: the other connection closes, its transaction and cursor are gone, a reconnect is refused; and an unaffected user or key keeps working.

## Not yours

REST (#2431; its nonces die with the family), the shell and the client libraries, `.github/**`.

Work from facts: read the code before you change it, and say so when a statement in this brief is wrong. Every client (Rust, TypeScript, Node, shell) gets a new capability in the same change; the wire dictionary, the shared vectors, the generated tables, the protocol pages and the guide follow. Every behaviour change has a test that fails without it; a server behaviour has a test over a real server in `crates/devtools/shamir-e2e`.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, npm/tsc/vitest builds and runs, WASM builds, e2e and integration harnesses, and any other command whose purpose is to build the project or run its tests. ALLOWED locally, scoped to the touched crates (plus dependents when a public signature changed): `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

Every cargo command goes through the machine-wide lock and the CPU cap given in the launch message, with `-j 3` (before the `--` of clippy) and `RUSTC_WRAPPER=` empty. Write its output to a log file OUTSIDE the repository and read the file; never pipe cargo output. A command that can take longer than ten minutes is started with the tool's `run_in_background: true` and you wait for its notification: never a bare `&`, never `sleep` polling. Never kill a process you did not start.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not push, do not open pull requests, do not start sub-agents.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed in the report with the reason.

For this lane: `cargo fmt` for the touched crates and the layout gate; do NOT run clippy or check, the orchestrator compiles the branch. In `crates/client/shamir-client-ts` you may run `npm ci` once, `npm run typecheck` and single vitest files, under the CPU cap of the launch message.

Report: one standalone message in English: what changed (file and line), the tests and why they fail without the change, wire changes, the commands you ran with their real results, what is not done, open doubts.
