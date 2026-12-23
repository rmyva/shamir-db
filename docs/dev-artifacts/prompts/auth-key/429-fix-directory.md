# Brief: AUTH-FIX-DIRECTORY (task #2429) - bootstrap rotation, key life cycle, enrollment signature

The branch replaces tickets and bearer tokens by password and key login, activation, signed requests and reconnect. The design is `docs/dev-artifacts/design/auth-key-session.md`. An independent review of the server found the defects below; the orchestrator confirmed the first one in the code and accepted the rest. Verify each one yourself before you change anything: if a finding is wrong, say so with the code that refutes it and leave the code alone.

## Items

1. BLOCKER: a login with the bootstrap token kills its own session. `shamir-sync/src/sync/connection/flow/scram_activation.rs` opens the family with the credential epoch E and creates the session with `now_ns`; then the bootstrap rotation calls `update_credentials`, which raises the epoch to E+1 and sets `tickets_invalid_before_ns = now_ns`. The first request is refused and the administrator is locked out, because the token is consumed and the new password is unknown. Give the rotation its own directory method that replaces the verifier and raises neither the epoch nor the time floor; `update_credentials` stays as it is for real password changes. The boot-time sweep of an unused token keeps working. Add an end-to-end test in the style of `tests/admin/ops/bootstrap_token_lifecycle_e2e.rs`: login with the token, then a signed request that succeeds, then the password is changed (or a key is enrolled) through that session, a second login works with the new credential, and the token does not.
2. A change of the credential epoch silently kills every key of the user (`credential_version` no longer matches) while the keys still look active, count toward the limit of eight and count as a recovery credential. DECISION: keys survive ordinary account changes (password change, role changes, `set_password_login_disabled`): the active keys are re-stamped with the new epoch in the SAME atomic batch as the change. Live sessions still end, because the epoch changed. Quarantine is different: restored keys must not come back by themselves, so releasing an account from quarantine marks its keys revoked in the same batch (visible as revoked, not counted), and the release output and the operations guide say that keys must be enrolled again. Check what this means for an account that has no password: the operator must not lose the last way in; look at the recovery command and report what happens. No path may leave a key that is listed as active but cannot log in.
3. The enrollment signature covers a bare nonce (`shamir-server/src/engine/db_handler/handlers/guards/auth_keys.rs`, `add_auth_key`). It must cover a domain tag and, length-prefixed like the other transcripts in `shamir-connect`, the server identity key, the account name, the public-key fingerprint, the challenge id, the nonce and the expiry. Put the transcript next to the others in `shamir-connect`, with test vectors shared between Rust and TypeScript the way the existing transcripts are. Change every signer: Rust client and shell, TypeScript client, Node binding, tests. If a client does not know one of the values, extend the challenge reply only when it cannot be known otherwise (the server identity comes from the authenticated session, never from the reply). Update the protocol pages.
4. `add_auth_key`: the epoch race. Pass the expected epoch into `enroll_auth_key` and check it under the write lock, so the rollback that ignores its error disappears.
5. The handler recognises "last recovery credential" by an error text: return a typed error.
6. Enrollment challenges have only a global limit of 256, so one user can block everyone: add a small per-user limit.
7. Audit: the actor of key administration is recorded as the user, not only as a session prefix. After a storage error between commit and persist, the next audit record must not overwrite the previous one, and a revoke that may have been committed still ends the sessions.
8. Key administration handlers hold the directory write lock across a synchronous disk flush on an async worker: move that work to `spawn_blocking`.

## Not yours

Everything under `shamir-sync/src/sync/connection` except the few lines item 1 needs in `scram_activation.rs`; `shamir-transport-http`; the REST dispatcher and verifier; reconnect in the clients. Another lane edits them right now.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, npm/tsc/vitest builds and runs, WASM builds, e2e and integration harnesses, and any other command whose purpose is to build the project or run its tests. ALLOWED locally, scoped to the touched crates (plus dependents when a public signature changed): `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

Every cargo command goes through the machine-wide lock and the CPU cap given in the launch message, with `-j 1` (before the `--` of clippy) and `RUSTC_WRAPPER=` empty. Write its output to a log file OUTSIDE the repository and read the file; never pipe cargo output. A command that can take longer than ten minutes is started with the tool's `run_in_background: true` and you wait for its notification: never a bare `&`, never `sleep` polling. Never kill a process you did not start.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not push, do not open pull requests, do not start sub-agents.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed in the report with the reason.

## Gates after your last edit

`cargo fmt`; then clippy, one crate per invocation, for `shamir-connect`, `shamir-server-security`, `shamir-sync`, `shamir-client`, `shamir-client-node`, `shamir-server`, `shamir-e2e`; the layout gate.

Every fix gets a test that would fail without it, written next to the existing tests of that code; expected values are computed by reading, because nothing can be executed here. Existing security checks are never relaxed to make a test or a flow work. Never put a secret into a log, an error or an assertion message.

## Report

One standalone message in English: per item the change (file and line), the test and why it fails without the fix; refuted findings with evidence; wire or stored-format changes; every gate with its exit code and whether it ran after the last edit; what is open. Never write "done" while an item is open.
