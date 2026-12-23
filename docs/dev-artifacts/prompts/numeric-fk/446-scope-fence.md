# Brief: SCOPE-FENCE (task #2446) - a batch with a stale dictionary is refused before it does anything

DATA INTEGRITY. On the numeric wire a request names fields by the ids of a repository dictionary, and `BatchRequest.scopes` carries for each repository the 16-byte incarnation of the dictionary the client used. The server checks it only for cursors and point reads (`validate_scope_fence` in `crates/server/shamir-server/src/engine/db_handler/repo_admin/support/cursor_support.rs`). A batch uses the scope table only for the position of a repository (`ExecScope::repo_scope_slot`, `crates/engine/shamir-engine/src/query/batch/exec/exec_scope.rs`); its incarnation is never compared with the live one. If a repository is dropped and re-created (or restored, or reseeded) by somebody else, a connection keeps sending the old ids, and the batch silently reads and WRITES the wrong fields. The code `dictionary_mismatch` exists on the wire, and no server code produces it. The orchestrator confirmed this by reading; confirm it again yourself with a failing test.

Read first: `docs/dev-artifacts/design/field-id-wire.md` (section B, scopes and fences), `docs/dev-artifacts/design/field-id-dictionary-delivery.md`, and how the lifecycle write admission of a repository works (`write_domain().admit()`, `dictionary_incarnation_admitted`).

## Goal

1. Every request whose execution uses field ids of a repository is refused with `dictionary_mismatch` when the declared incarnation is not the live one: batches, nested batches, for-each bodies, stored calls with documents, transactions at EVERY `tx_execute` (not only at begin), subscriptions when they are opened, cursors and point reads (they answer `invalid_request` today; make them consistent). Nothing has happened when this answer is sent: no write, no side effect, no lock kept.
2. The check and the execution are covered by the same admission, so that a drop and re-create between the two is impossible. Think through: a batch over several repositories; a batch that itself creates, drops or renames a repository; operations of the batch that run in later stages; an open transaction whose repository is replaced; replication apply and local callers (they are not network requests and have no scopes).
3. A request that uses field ids of a repository WITHOUT declaring its scope is refused as well: find out what happens today and what the design says. A request without any field id needs no scope and pays nothing.
4. What happens to subscriptions and cursors that are already open when the repository is replaced: they must end with a clear reason and never deliver ids of another dictionary.
5. Cost: no additional storage read per batch on the hot path; the live incarnation is already in memory or gets there. Say what the check costs.

The clients already understand the code: TypeScript discards its dictionary and retries once; Rust is getting the same (task #2440). The retry is safe only because of goal 1, so state this guarantee in the protocol pages.

Tests: engine and server tests for each case of goals 1 to 4, among them the scenario "client A caches, client B drops and re-creates the repository with other field names in another order, client A writes": today A's row lands in wrong fields, afterwards it is refused and nothing is written; a race test with an interleaving that is forced, not timed; an end-to-end test in `shamir-e2e` with two connections. Use `crates/devtools/shamir-e2e` conventions.

## Not yours

Clients; the code space of the errors and `wire_faults.rs` beyond one arm if you need it (task #2438 rewrites that table); the `tx` layer is being moved to its own crate by task #2417 (`crates/engine/shamir-engine/src/tx/**`, `repo/**`): keep edits there minimal and name each one in the report; `.github/**`, `scripts/ci/**`.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, npm/tsc/vitest builds and runs, WASM builds, e2e and integration harnesses, and any other command whose purpose is to build the project or run its tests. ALLOWED locally, scoped to the touched crates (plus dependents when a public signature changed): `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

Every cargo command goes through the machine-wide lock and the CPU cap given in the launch message, with `-j 1` (before the `--` of clippy) and `RUSTC_WRAPPER=` empty. Write its output to a log file OUTSIDE the repository and read the file; never pipe cargo output. A command that can take longer than ten minutes is started with the tool's `run_in_background: true` and you wait for its notification: never a bare `&`, never `sleep` polling. Never kill a process you did not start.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not push, do not open pull requests, do not start sub-agents.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed in the report with the reason.

For this lane: `cargo fmt`, the layout gate, and clippy ONLY for `shamir-engine` and `shamir-server` (one invocation, through the wrapper of the launch message) after your last edit; the orchestrator does the rest.

Report: one standalone message in English: the confirmed defect with the exact path; the design (where the check sits, which admission covers it, the cases of goal 2); changes with file and line; tests and why they fail without the change; the cost; what is open.
