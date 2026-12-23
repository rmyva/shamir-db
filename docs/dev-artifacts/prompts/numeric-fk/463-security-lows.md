# Brief: SECURITY-LOWS (task #2463) - the low findings of the security review before landing

A read-only review of the integration branch found no blocker, high or medium issue and five low ones. Confirm each by reading before you change it.

## Goal

1. REST: a request that carries only a session handle, with any well-formed nonce and proof, must not refresh the idle timer of the family or session row and must not spend the request budget that the owner shares with its stream connections. Both move behind the proof. Admission before the body stays bounded by limits that an outsider cannot use against the owner (`server_launcher/http/rest_session_verifier.rs`, about lines 41, 132, 138).
2. A session that is dropped because of the per-user cap or because it expired must be disconnected like a logged-out one: its connection is told, pushes stop, and it leaves nothing behind (`net/shamir-connect/src/server/state/family/store.rs`, about lines 242 and 452; `sync/connection/flow/request.rs`, about lines 60-64). Another lane (branch `session-cut-2456`, commits 0901d3dfb and 822a3daa4, read them) already routes eviction through a full teardown: do not duplicate it; cover what it does not, in a way that merges cleanly.
3. A user without superuser rights can unbind a validator through a schema migration, although the direct operation is refused (`schema_migration/function_family/admission.rs`, about lines 45-69). Require the same authority as outside a migration.
4. The protocol documents advertise `--regen-bootstrap`, which does not exist (`IMPLEMENTATION_GUIDE.md` about line 499, `diagrams/03-bootstrap.md` about line 81). Replace it with the recovery that really works today, checked against the code, and say plainly what cannot be recovered. Do not add a recovery command: that is a separate decision of the owner (#2452).
5. The design `auth-key-session.md` section 4 says that a handle rotates every five minutes and that keepalives do not count as activity. Neither is implemented (`rotate` is called only from tests; `Ping` counts). Implement them if it is a contained change with every client following; otherwise correct the design and the pages to describe what the server does, and say in your report why.

## Not yours

The other lanes of the second landing (Node, TypeScript and shell clients, revocation teardown), `.github/**`.

Work from facts: read the code before you change it, and say so when a statement in this brief is wrong. Every client (Rust, TypeScript, Node, shell) gets a new capability in the same change; the wire dictionary, the shared vectors, the generated tables, the protocol pages and the guide follow. Every behaviour change has a test that fails without it; a server behaviour has a test over a real server in `crates/devtools/shamir-e2e`.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, npm/tsc/vitest builds and runs, WASM builds, e2e and integration harnesses, and any other command whose purpose is to build the project or run its tests. ALLOWED locally, scoped to the touched crates (plus dependents when a public signature changed): `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

Every cargo command goes through the machine-wide lock and the CPU cap given in the launch message, with `-j 3` (before the `--` of clippy) and `RUSTC_WRAPPER=` empty. Write its output to a log file OUTSIDE the repository and read the file; never pipe cargo output. A command that can take longer than ten minutes is started with the tool's `run_in_background: true` and you wait for its notification: never a bare `&`, never `sleep` polling. Never kill a process you did not start.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not push, do not open pull requests, do not start sub-agents.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed in the report with the reason.

For this lane: `cargo fmt` for the touched crates and the layout gate; do NOT run clippy or check, the orchestrator compiles the branch. In `crates/client/shamir-client-ts` you may run `npm ci` once, `npm run typecheck` and single vitest files, under the CPU cap of the launch message.

Report: one standalone message in English: what changed (file and line), the tests and why they fail without the change, wire changes, the commands you ran with their real results, what is not done, open doubts.
