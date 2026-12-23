# Brief: MIGRATION-ARTIFACT-RIGHTS (task #2449) - a database manager cannot create server-global code

An application schema migration is authorized by `Manage` on its database (`is_coarse_admin_gate_exempt` in `crates/server/shamir-server/src/engine/db_handler/handlers/admin.rs`). It may contain operations that create functions and validators, which are global to the server. `fn://` grants `Create` by default and `compiler://` is `0o755`, so a user who manages one database and is not a superuser can create server-global code, and with Rust source make the server run `cargo` on the host behind a lexical guard only. Found by reading; confirm the path first.

## Goal

1. Creating or replacing a function or validator inside a migration needs the same authority as the same operation outside a migration. Checking an artifact inside a migration follows the same rule when it compiles source. A migration without such operations keeps its present rights.
2. The refusal comes before anything is compiled, written or journaled, at every entry (plan, apply, resume and retry of a migration), and uses the existing permission code.
3. `compiler://` is closed by default for everybody except a superuser; an administrator can still open it with the ordinary access operations. Say what happens to a database that already stores the old default.
4. Look for other routes by which a user without superuser rights reaches artifact creation or compilation (batches, stored procedures, nested calls, `definer` functions, replication) and close or report each.
5. `KNOWN_LIMITATIONS.md` and the guide say what is true afterwards.

## Not yours

The REST listener, logout, the bootstrap flow (lanes #2431, #2433, #2435), `.github/**`.

Work from facts: read the code before you change it, and say so when a statement in this brief is wrong. Every client (Rust, TypeScript, Node, shell) gets a new capability in the same change; the wire dictionary, the shared vectors, the generated tables, the protocol pages and the guide follow. Every behaviour change has a test that fails without it; a server behaviour has a test over a real server in `crates/devtools/shamir-e2e`.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, npm/tsc/vitest builds and runs, WASM builds, e2e and integration harnesses, and any other command whose purpose is to build the project or run its tests. ALLOWED locally, scoped to the touched crates (plus dependents when a public signature changed): `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

Every cargo command goes through the machine-wide lock and the CPU cap given in the launch message, with `-j 3` (before the `--` of clippy) and `RUSTC_WRAPPER=` empty. Write its output to a log file OUTSIDE the repository and read the file; never pipe cargo output. A command that can take longer than ten minutes is started with the tool's `run_in_background: true` and you wait for its notification: never a bare `&`, never `sleep` polling. Never kill a process you did not start.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not push, do not open pull requests, do not start sub-agents.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed in the report with the reason.

For this lane: `cargo fmt` for the touched crates and the layout gate; do NOT run clippy or check, the orchestrator compiles the branch. In `crates/client/shamir-client-ts` you may run `npm ci` once, `npm run typecheck` and single vitest files, under the CPU cap of the launch message.

Report: one standalone message in English: what changed (file and line), the tests and why they fail without the change, wire changes, the commands you ran with their real results, what is not done, open doubts.
