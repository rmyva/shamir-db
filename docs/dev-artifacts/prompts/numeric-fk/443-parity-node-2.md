# Brief: CLIENT-PARITY Node, step 2 (task #2443)

Step 1 is in your base: `execute` goes through the lowering of the TypeScript package (`@shamir/client/numeric`). The native addon binds the Rust client.

The owner's rule of 22.12: every client offers every capability of the server. Start with your own table: each `DbRequest`, each `BatchOp`, each option and limit of the server against this client (`docs/guide-docs/guide/client-matrix.md` is the public form of it), and close what is missing. The list below comes from an audit of the morning of 22.12; other lanes have closed parts of it since, so check each point first. `client-matrix.md` and the page of this client are true when you finish. Tests for each capability; live tests against a real server where the client has a live suite, written now and run by CI.

## Goal

1. Interactive transactions, cursors with their page size, subscriptions with push delivery and back-pressure (state what happens when the consumer is slow), operator status, get record, DDL operation status, waiting for visibility.
2. Superuser operations, login keys (list, enroll, add, revoke), key login and reconnect of the browser profile, rotation and KDF hints, signing (`hmacTagHex`) and automatic signing where the Rust client signs.
3. Typed errors for visibility, envelope and session; retry classification equal to TypeScript (the Node list lacks `wal_retention_exceeded`); an unknown outcome is never retryable.
4. Names travel through the one lowering in the TypeScript package everywhere: no second implementation of names or numbers in the addon or the wrapper. If the executor lacks an entry (transaction, cursor, subscription), extend its public interface in the TypeScript package minimally.
5. `native/index.d.ts` and `js/wrapper.d.ts` match what napi generates; the wrapper is split by topic before it grows past its limit.

## Not yours

REST sessions (#2431), the TypeScript client beyond the executor (#2442 works there; keep your change there small and name it), the server, the shell, `.github/**`.

Work from facts: read the code before you change it, and say so when a statement in this brief is wrong. Every client (Rust, TypeScript, Node, shell) gets a new capability in the same change; the wire dictionary, the shared vectors, the generated tables, the protocol pages and the guide follow. Every behaviour change has a test that fails without it; a server behaviour has a test over a real server in `crates/devtools/shamir-e2e`.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, npm/tsc/vitest builds and runs, WASM builds, e2e and integration harnesses, and any other command whose purpose is to build the project or run its tests. ALLOWED locally, scoped to the touched crates (plus dependents when a public signature changed): `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

Every cargo command goes through the machine-wide lock and the CPU cap given in the launch message, with `-j 3` (before the `--` of clippy) and `RUSTC_WRAPPER=` empty. Write its output to a log file OUTSIDE the repository and read the file; never pipe cargo output. A command that can take longer than ten minutes is started with the tool's `run_in_background: true` and you wait for its notification: never a bare `&`, never `sleep` polling. Never kill a process you did not start.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not push, do not open pull requests, do not start sub-agents.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed in the report with the reason.

For this lane: `cargo fmt` for the touched crates and the layout gate; do NOT run clippy or check, the orchestrator compiles the branch. In `crates/client/shamir-client-ts` you may run `npm ci` once, `npm run typecheck` and single vitest files, under the CPU cap of the launch message.

Report: one standalone message in English: what changed (file and line), the tests and why they fail without the change, wire changes, the commands you ran with their real results, what is not done, open doubts.
