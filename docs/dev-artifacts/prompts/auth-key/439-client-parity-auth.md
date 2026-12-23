# Brief: CLIENT-PARITY-AUTH (task #2439, part 1) - password change and server identity are the same in every client

OWNER RULE (2026-12-22): all clients are kept up to date. A capability of the server that an application or an operator needs exists in the Rust SDK, the TypeScript client, the Node package and, where it makes sense for a person at a terminal, the shell. The names, the arguments, the checks and the errors correspond.

## Items

1. Password change (`ChangePasswordChallenge` / `ChangePasswordVerify`) exists only in the TypeScript client (`crates/client/shamir-client-ts/src/core/client/client-internals.ts`). Add it to the Rust SDK (`crates/client/shamir-client`; the primitives are in `shamir-connect/src/client/changepw.rs`), to the Node package (binding, wrapper, type declarations) and to the shell. The choice what happens to the login keys (`keep_active` or `revoke_all`) is mandatory everywhere and has no default: a required argument in Rust; in Node a missing or unknown value is refused before anything is sent; in the shell a required flag whose absence is an error explaining both values. The passwords in the shell come from a hidden prompt or stdin, never from argv. The channel binding of the session is used as in TypeScript, for every transport. The old and the new password and all derived keys are wiped on every path. After the change the server ends all sessions, this one included: each client reports that clearly, and the documentation says what to do next.
2. `serverPubKeyPin()` returns the fingerprint of the server key in Rust and Node, but the key itself in TypeScript: it returns the fingerprint everywhere, so that it can be passed as the pin of the next connection.
3. Rust and Node refuse an unknown server without saying which fingerprint it showed. Add the typed error that TypeScript has (`UnknownServerError` with the presented pin), so that an application can show it and retry explicitly. The shell shows it and says how to accept it.
4. A reconnected Rust client does not know its account name and must pass `for_user` to enroll a key; carry the account over a reconnect, as in TypeScript. Check Node and shell for the same gap.

Tests: unit tests in each client; end-to-end tests against a real server for Rust (TCP with TLS, and one of WebSocket or IPC) and the shell: change the password, the old one fails, the new one logs in and SENDS A REQUEST, for both key choices; Node live tests under `tests/e2e` in the style of `23-key-login.test.js` (they run in CI). Documentation: `node-client.md`, the Rust client guide, the shell guide, `client-matrix.md` (rows for all of the above), the protocol pages if they name clients.

The generated `native/index.d.ts` and `native/index.js` of the Node package cannot be regenerated here: edit them exactly as the generator would, by the pattern of the neighbouring methods; CI checks for drift.

## Not yours

The execution of batches from Node (`execute`, the numeric executor), the lowering and dictionary code of the TypeScript client, REST, logout, `.github/**`, `scripts/ci/**`. `src/core/client/client.ts` of the TypeScript client has 998 of 1000 allowed lines and another lane is taking code out of it: do not add lines there.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, npm/tsc/vitest builds and runs, WASM builds, e2e and integration harnesses, and any other command whose purpose is to build the project or run its tests. ALLOWED locally, scoped to the touched crates (plus dependents when a public signature changed): `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

Every cargo command goes through the machine-wide lock and the CPU cap given in the launch message, with `-j 1` (before the `--` of clippy) and `RUSTC_WRAPPER=` empty. Write its output to a log file OUTSIDE the repository and read the file; never pipe cargo output. A command that can take longer than ten minutes is started with the tool's `run_in_background: true` and you wait for its notification: never a bare `&`, never `sleep` polling. Never kill a process you did not start.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not push, do not open pull requests, do not start sub-agents.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed in the report with the reason.

For this lane: run `cargo fmt` for the touched crates and the layout gate; do NOT run clippy or check, the orchestrator compiles the merged branch. In `crates/client/shamir-client-ts` you may run `npm ci` once, `npm run typecheck` and single vitest files, under the CPU cap of the launch message.

Report: one standalone message in English: per item and per client what exists now (file and line, public signature), the tests, the gates you ran, what is open. Do not ask whether a client should get something: if it is missing and belongs to these items, add it.
