# Brief: AUTH-LOWS (task #2435) - the remaining findings of the authorization review

## Goal

1. Origins: a wildcard or an `http://` Origin in the allow list is accepted without a warning (`crates/net/shamir-transport-ws`, `browser.rs`, about line 74). Decide from the design and the threat model: refuse what is never safe, warn once at start for what is safe only on loopback.
2. A start without the original `--bootstrap-user` creates a second superuser `admin`. A directory that already has a superuser never gets another one from the bootstrap path; the message says what was found and what to do.
3. The shell does not check the permissions of a key file. Use the workspace's own helper crate for private files on Unix and Windows; a file that others can read is refused with the command that repairs it.
4. New capability, approved by the owner on 22.12: after the login with the bootstrap token, the administrator may set an own password ONCE. Today such an administrator can enroll a key within five minutes or create another administrator, but cannot set a password. Rules: only in a session that was created by the bootstrap token and only while the account has never had a password chosen by its owner; single use, atomic under concurrent attempts and across a restart; the same password rules as elsewhere; the mandatory choice what happens to the login keys (`keep_active` or `revoke_all`) stays; the bootstrap token is dead afterwards; it is written to the audit log. Extend the existing password change if that is cleaner than a new operation, and explain the choice. No other session type gains a way to change a password without the old one.

## Not yours

REST (#2431), logout and kick (#2433), migration rights (#2449), `.github/**`.

Work from facts: read the code before you change it, and say so when a statement in this brief is wrong. Every client (Rust, TypeScript, Node, shell) gets a new capability in the same change; the wire dictionary, the shared vectors, the generated tables, the protocol pages and the guide follow. Every behaviour change has a test that fails without it; a server behaviour has a test over a real server in `crates/devtools/shamir-e2e`.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, npm/tsc/vitest builds and runs, WASM builds, e2e and integration harnesses, and any other command whose purpose is to build the project or run its tests. ALLOWED locally, scoped to the touched crates (plus dependents when a public signature changed): `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

Every cargo command goes through the machine-wide lock and the CPU cap given in the launch message, with `-j 3` (before the `--` of clippy) and `RUSTC_WRAPPER=` empty. Write its output to a log file OUTSIDE the repository and read the file; never pipe cargo output. A command that can take longer than ten minutes is started with the tool's `run_in_background: true` and you wait for its notification: never a bare `&`, never `sleep` polling. Never kill a process you did not start.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not push, do not open pull requests, do not start sub-agents.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed in the report with the reason.

For this lane: `cargo fmt` for the touched crates and the layout gate; do NOT run clippy or check, the orchestrator compiles the branch. In `crates/client/shamir-client-ts` you may run `npm ci` once, `npm run typecheck` and single vitest files, under the CPU cap of the launch message.

Report: one standalone message in English: what changed (file and line), the tests and why they fail without the change, wire changes, the commands you ran with their real results, what is not done, open doubts.
