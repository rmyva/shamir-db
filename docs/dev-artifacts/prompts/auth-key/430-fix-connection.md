# Brief: AUTH-FIX-CONNECTION (task #2430) - frame decoding, authority, reconnect, REST gate

The branch replaces tickets and bearer tokens by password and key login, activation, signed requests and reconnect. The design is `docs/dev-artifacts/design/auth-key-session.md`. An independent review of the server found the defects below; the orchestrator confirmed the first one in the code and accepted the rest. Verify each one yourself before you change anything: if a finding is wrong, say so with the code that refutes it and leave the code alone.

## Items

1. Memory amplification by a logged-in user: a request frame is expanded into an `rmpv::Value` tree before its shape and proof are checked (`shamir-connect/src/common/model/session/proof_envelope.rs`, `shamir-sync/src/sync/connection/request_loop.rs`). A 16 MiB frame of nils becomes hundreds of megabytes. Decode the outer frame and the envelope straight into typed tuples with borrowed byte fields, exact array lengths and the same strictness as today (canonical form, trailing bytes, duplicate or extra members refused with the same errors). Memory before the proof check stays proportional to the frame with a factor close to one. Look for the same pattern on every path that reads bytes from a peer before the proof is checked, and on the client side of the same frames.
2. Key login binds the listener's bind address as the canonical authority (`shamir-server/src/engine/server/server_launcher/listeners.rs`). With `0.0.0.0:PORT` no client can match it. Add an optional `authority` setting per listener, validated like the REST one; without it, a loopback address uses `addr`; for any other address key login on that listener is refused with a clear configuration error or start-up warning (choose what fits the existing validation, and explain). Trace what each client (Rust, shell, TypeScript, Node) signs by default and make the default match a normal deployment: the host and port the user dialled. Document it.
3. REST cannot authenticate anybody: nothing issues request nonces and no session family gets the REST audience, and the listener has neither connection nor rate limits. Until task #2431 finishes it, starting the server with the REST listener enabled is a configuration error that says so. Tests of the HTTP transport itself stay. Say so in the guide pages and in `KNOWN_LIMITATIONS.md`.
4. The reconnect challenge does not cover the server identity key, and the version is echoed from the client: put both into the reconnect transcript, in Rust and TypeScript, with the shared vectors.
5. Reconnect does not detach the old connection: its subscriptions keep pushing until its next request or the idle timeout. The design says to cancel its work. The liveness probe of the subscription bridge must compare the generation and must not count as activity.
6. The grant frame of key login is written without a timeout; every pre-session write gets the same bound as the other handshake steps.
7. `record_auth_key_use` flushes to disk on an async worker during login: `spawn_blocking`.
8. Challenge expiry is compared with a time taken before the challenge was sent (activation, key login, reconnect): take the clock when the answer arrives.
9. `open_family` evicts before it reserves the node slot, so evicted ids are lost if the reservation fails: reserve first, or return the evicted ids with the error.
10. A failed activation MAC is audited like a wrong password proof.

## Not yours

`shamir-server-security/src/security/user_directory`, the key administration handlers, the bootstrap rotation block at the end of `scram_activation.rs`, key enrollment in the clients. Another lane edits them right now.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, npm/tsc/vitest builds and runs, WASM builds, e2e and integration harnesses, and any other command whose purpose is to build the project or run its tests. ALLOWED locally, scoped to the touched crates (plus dependents when a public signature changed): `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

Every cargo command goes through the machine-wide lock and the CPU cap given in the launch message, with `-j 1` (before the `--` of clippy) and `RUSTC_WRAPPER=` empty. Write its output to a log file OUTSIDE the repository and read the file; never pipe cargo output. A command that can take longer than ten minutes is started with the tool's `run_in_background: true` and you wait for its notification: never a bare `&`, never `sleep` polling. Never kill a process you did not start.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not push, do not open pull requests, do not start sub-agents.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed in the report with the reason.

## Gates after your last edit

`cargo fmt`; then clippy, one crate per invocation, for `shamir-connect`, `shamir-transport-http`, `shamir-server-security`, `shamir-sync`, `shamir-client`, `shamir-client-node`, `shamir-server`, `shamir-e2e`; the layout gate.

Every fix gets a test that would fail without it, written next to the existing tests of that code; expected values are computed by reading, because nothing can be executed here. Existing security checks are never relaxed to make a test or a flow work. Never put a secret into a log, an error or an assertion message.

## Report

One standalone message in English: per item the change (file and line), the test and why it fails without the fix; refuted findings with evidence; wire or stored-format changes; every gate with its exit code and whether it ran after the last edit; what is open. Never write "done" while an item is open.
