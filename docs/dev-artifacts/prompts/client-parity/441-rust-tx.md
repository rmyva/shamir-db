# Brief: RUST-TX (task #2441) - transactions, superuser, signing and browser key login in the Rust SDK

An audit of the clients found that the Rust SDK (`crates/client/shamir-client`) lacks things the TypeScript client has. Verify each point first; the TypeScript client is the model for behaviour, Rust idiom decides the form.

1. Interactive transactions: `tx_begin`, `tx_execute`, `tx_rollback` are missing; `tx_commit` exists, but there is no way to get a handle. Provide them with all options of the wire (isolation, durability, visibility wait, timeouts), and a small scope type that rolls back when it is dropped without a commit (best effort, documented), so that a handle cannot be forgotten. The outcome of a commit stays precise: committed, aborted with reason, unknown. An unknown outcome is never retried by the SDK.
2. `set_superuser` (with its HMAC), next to the existing `set_replicator`.
3. Signing of destructive operations: 25 batch operations need an HMAC tag; today only chmod, chown and chgrp are signed by typed helpers. Provide one public way to sign ANY batch operation that needs it with the session's key, over the canonical form the server checks, and use it in the typed helpers. The signing key never leaves the client object. The shared vectors for the tags cover every one of the operations.
4. Key login over the browser-profile WebSocket (`src/client/session/entry_ws.rs`): password login and reconnect exist, key login does not.
5. `ClientError` gets `is_retryable()` and the client action (what the application should do) with the same table as TypeScript (`core/support/errors.ts`); a write with an unknown outcome is not retryable. Task #2438 is adding codes to the closed code space in parallel: write the table so that a new code cannot be forgotten (an exhaustive match).

Tests: unit tests; end-to-end tests against a real server: transaction commit, rollback, conflict, drop without commit, handle after disconnect; superuser; each signed operation is accepted, and refused with a wrong tag; browser key login followed by a request. Documentation: Rust client guide, `client-matrix.md` rows including a per-transport row for key login.

Not yours: naming of rows and the dictionary cache (`src/interner_cache`, task #2440); password change, pin and unknown-server error, account after reconnect (task #2439, it edits `entry.rs`, `client.rs`, `error.rs` for one variant: keep edits there narrow); the other clients; `.github/**`, `scripts/ci/**`.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, npm/tsc/vitest builds and runs, WASM builds, e2e and integration harnesses, and any other command whose purpose is to build the project or run its tests. ALLOWED locally, scoped to the touched crates (plus dependents when a public signature changed): `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

Every cargo command goes through the machine-wide lock and the CPU cap given in the launch message, with `-j 1` (before the `--` of clippy) and `RUSTC_WRAPPER=` empty. Write its output to a log file OUTSIDE the repository and read the file; never pipe cargo output. A command that can take longer than ten minutes is started with the tool's `run_in_background: true` and you wait for its notification: never a bare `&`, never `sleep` polling. Never kill a process you did not start.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not push, do not open pull requests, do not start sub-agents.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed in the report with the reason.

For this lane: run `cargo fmt` for the touched crates and the layout gate; do NOT run clippy or check, the orchestrator compiles the merged branch. Hand-check the Rust code for everything the compiler would refuse.

Report: one standalone message in English: per item the public API (signature, file and line), the behaviour, the tests and why they fail without the change, what the documentation says now, the gates you ran, what is open. The owner has decided that all clients are kept complete: do not ask whether something should be added.
