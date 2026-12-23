# Brief: AUTH-LOGOUT (task #2433) - end a session, own or somebody else's

`docs/dev-artifacts/design/auth-key-session.md`, section 4, requires logout and kick, but no such operation exists. `close()` closes only the socket; a copied handle plus holder key can reconnect until the idle or absolute limit of the session.

## Goal

1. Logout: a session ends its own family. The handle, every generation, all sockets, subscriptions, cursors and interactive transactions of the family end; a reconnect is refused. The caller receives an answer before the connection closes. An option ends all other sessions of the same user as well.
2. Kick: a superuser ends the sessions of a named user (all, or one session chosen from a listing). If no listing of sessions exists, add the smallest one that makes the choice possible, without secrets or handles in it. Follow the rules that the neighbouring administrative operations use for HMAC tags and audit.
3. Decide from the code how logout and kick interact with a reconnect that is already running and with a write that is being committed; the design says that a committed write is not reversed.
4. In every client, `logout()` also forgets the locally stored session material; `close()` keeps its meaning. The browser client does not delete enrolled login keys on logout.
5. Outstanding REST nonces of the family must die with it. REST issuing is built in lane #2431; revoke through the family so that it works without special code, and name the hook in the report.

## Not yours

The REST listener (#2431), the bootstrap flow and key file permissions (#2435), migration rights (#2449), `.github/**`.

Work from facts: read the code before you change it, and say so when a statement in this brief is wrong. Every client (Rust, TypeScript, Node, shell) gets a new capability in the same change; the wire dictionary, the shared vectors, the generated tables, the protocol pages and the guide follow. Every behaviour change has a test that fails without it; a server behaviour has a test over a real server in `crates/devtools/shamir-e2e`.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, npm/tsc/vitest builds and runs, WASM builds, e2e and integration harnesses, and any other command whose purpose is to build the project or run its tests. ALLOWED locally, scoped to the touched crates (plus dependents when a public signature changed): `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

Every cargo command goes through the machine-wide lock and the CPU cap given in the launch message, with `-j 3` (before the `--` of clippy) and `RUSTC_WRAPPER=` empty. Write its output to a log file OUTSIDE the repository and read the file; never pipe cargo output. A command that can take longer than ten minutes is started with the tool's `run_in_background: true` and you wait for its notification: never a bare `&`, never `sleep` polling. Never kill a process you did not start.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not push, do not open pull requests, do not start sub-agents.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed in the report with the reason.

For this lane: `cargo fmt` for the touched crates and the layout gate; do NOT run clippy or check, the orchestrator compiles the branch. In `crates/client/shamir-client-ts` you may run `npm ci` once, `npm run typecheck` and single vitest files, under the CPU cap of the launch message.

Report: one standalone message in English: what changed (file and line), the tests and why they fail without the change, wire changes, the commands you ran with their real results, what is not done, open doubts.
