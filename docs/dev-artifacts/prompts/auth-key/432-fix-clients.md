# Brief: AUTH-FIX-CLIENTS (task #2432) - the three clients verify the server equally strictly

The branch replaces tickets and bearer tokens by password and key login, activation, signed requests and reconnect. The design is `docs/dev-artifacts/design/auth-key-session.md`. An independent review of the clients found the defects below. Verify each one yourself before you change anything: if a finding is wrong, say so with the code that refutes it and leave the code alone. Paths are relative to `crates/client/`.

## Items

1. HIGH: TypeScript reconnect accepts any server when the caller passes neither `trustedPin` nor `expectedServerIdentityKey` (`shamir-client-ts/src/core/protocol/session/open.ts`, `openReconnectSession`; `session-wire/reconnect.ts`). A man in the middle signs a challenge with its own key and receives every later request. DECISION: the server pin travels together with the handle and the holder key in the value the SDK gives for a later reconnect, and it is checked before the client proves anything. A call without a pin is refused before a single byte is sent. Rust and Node already do this; make the behaviour and the names match them.
2. HIGH: generating a browser key with a custom `databaseName` deletes every key already stored there: the capability probe runs inside that database and then deletes it (`shamir-client-ts/src/platform/browser-key/capability.ts`, `credential.ts`). The probe always uses its own random database name and can never delete a database it did not create. Test: two keys generated one after the other in one named database are both loadable; a direct call of the exported probe with an existing name leaves its contents.
3. DECISION: no client trusts an unknown server by default. In TypeScript `acceptNewHost` defaults to `false` for password login; key login requires a pin and has no trust-on-first-use at all, as in Rust and Node. The refusal is a typed error that carries the fingerprint the server presented, so that an application can show it to the user and retry explicitly. Update every test, example, guide page and e2e script that relied on the old default: they pass the pin, or `acceptNewHost: true` where the test is about something else.
4. Key login silently accepts a signed rotation of the server identity and hands back the new pin (Rust `shamir-client/src/client/handshake/key_login.rs`, TypeScript `session-wire/key_login.ts`), while password login refuses and asks the caller. Make key login behave like password login in all three clients.
5. Rust password login does not compare the `internal_identity` of the activation grant with the signed session id; TypeScript does. Add the comparison.
6. The default Origin of the TypeScript browser client is built from the database host, but a browser sends the origin of the page: default to `location.origin` in a browser. Outside a browser keep the present behaviour.
7. TypeScript password login wipes `clientKey` only on success and never wipes `serverKey`: wipe both on every path.
8. TypeScript skips the Origin comparison in the reconnect challenge when no origin was supplied; Rust always compares. Compare always.
9. The guide pages and package READMEs promise a `kickSession` operation that does not exist. State what works today to end a session (password change, key revocation, server restart, idle and absolute limits) and that `close()` only closes the connection. A logout request is a separate task (#2433): do not implement it.

## Not yours

Key enrollment signing in any client (lane #2429); the reconnect transcript bytes, the canonical authority default and the frame decoding (lane #2430); the server crates. Both lanes touch some of the same TypeScript files: keep every edit narrow and do not reformat.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, npm/tsc/vitest builds and runs, WASM builds, e2e and integration harnesses, and any other command whose purpose is to build the project or run its tests. ALLOWED locally, scoped to the touched crates (plus dependents when a public signature changed): `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

Every cargo command goes through the machine-wide lock and the CPU cap given in the launch message, with `-j 1` (before the `--` of clippy) and `RUSTC_WRAPPER=` empty. Write its output to a log file OUTSIDE the repository and read the file; never pipe cargo output. A command that can take longer than ten minutes is started with the tool's `run_in_background: true` and you wait for its notification: never a bare `&`, never `sleep` polling. Never kill a process you did not start.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not push, do not open pull requests, do not start sub-agents.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed in the report with the reason.

## Gates after your last edit

`cargo fmt`; then clippy, one crate per invocation, for `shamir-client`, `shamir-client-node`, `shamir-e2e`; the layout gate. TypeScript is not compiled here: check every changed type and call site by reading, the orchestrator runs `tsc` and the unit tests afterwards.

Every fix gets a test that would fail without it, next to the existing tests; expected values are computed by reading. Existing checks are never relaxed. Never put a secret into a log, an error or an assertion message.

## Report

One standalone message in English: per item the change (file and line), the test and why it fails without the fix; refuted findings with evidence; public API changes of each client; every gate with its exit code and whether it ran after the last edit; what is open. Never write "done" while an item is open.
