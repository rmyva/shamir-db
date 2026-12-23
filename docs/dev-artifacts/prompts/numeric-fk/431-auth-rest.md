# Brief: AUTH-REST-FINISH (task #2431) - database REST works with the new sessions

The approved design (`docs/dev-artifacts/design/auth-key-session.md`, section 5) keeps database REST. The security review found that it cannot work: `RestNonceStore::issue` has no production caller and no session family gets the `rest:<authority>` audience (F3); there are no connection or rate limits and up to 16 MiB of body are buffered before the handle is looked up (F2); each request makes a fresh `Session`, which resets rate and in-flight limits, drops the permit before execution, sets `created_at` to now so that an old login looks fresh, and does not refuse user administration inside a batch (F8). Today the listener refuses to start.

## Goal

1. Implement section 5 exactly: a REST-only session obtained over the authenticated control connection for a configured HTTPS authority; up to 32 one-use nonces per family, 30 seconds, one generation; the proof over the actually transmitted body; header and admission checks before the body is read; the nonce consumed atomically against the still-live generation; no redirects, ambiguous targets or duplicate security headers.
2. F2, F3 and F8 are closed: limits of connections, rate and in-flight requests are those of the family, shared with its stream connections; permits live until the response is ready; the login time is that of the family; everything that the design excludes from REST is refused, also nested in a batch.
3. Shutdown drains the listener and its tasks within the existing shutdown owner; no detached task remains (task #2055 will build a common registry).
4. The start-up refusal is removed only when the listener is complete; an incomplete configuration still refuses to start with a clear message.
5. Rust, TypeScript (Node and browser entries), Node and the shell can obtain the REST session and send `ping` and `request`. A lost reply to a write is reported as an unknown outcome and is not retried.
6. Tests over a real server: success, replay of a nonce, changed body, method, path or authority, expired nonce, old generation, revoked family, limits, shutdown during a request.

## Not yours

Logout and kick (#2433; the family is the point where both meet), the bootstrap flow (#2435), migration rights (#2449), `.github/**`.

Work from facts: read the code before you change it, and say so when a statement in this brief is wrong. Every client (Rust, TypeScript, Node, shell) gets a new capability in the same change; the wire dictionary, the shared vectors, the generated tables, the protocol pages and the guide follow. Every behaviour change has a test that fails without it; a server behaviour has a test over a real server in `crates/devtools/shamir-e2e`.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, npm/tsc/vitest builds and runs, WASM builds, e2e and integration harnesses, and any other command whose purpose is to build the project or run its tests. ALLOWED locally, scoped to the touched crates (plus dependents when a public signature changed): `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

Every cargo command goes through the machine-wide lock and the CPU cap given in the launch message, with `-j 3` (before the `--` of clippy) and `RUSTC_WRAPPER=` empty. Write its output to a log file OUTSIDE the repository and read the file; never pipe cargo output. A command that can take longer than ten minutes is started with the tool's `run_in_background: true` and you wait for its notification: never a bare `&`, never `sleep` polling. Never kill a process you did not start.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not push, do not open pull requests, do not start sub-agents.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed in the report with the reason.

For this lane: `cargo fmt` for the touched crates and the layout gate; do NOT run clippy or check, the orchestrator compiles the branch. In `crates/client/shamir-client-ts` you may run `npm ci` once, `npm run typecheck` and single vitest files, under the CPU cap of the launch message.

Report: one standalone message in English: what changed (file and line), the tests and why they fail without the change, wire changes, the commands you ran with their real results, what is not done, open doubts.
