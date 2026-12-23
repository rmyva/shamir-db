# Brief: RUST-ROWS (task #2440) - the Rust SDK speaks field names on every path

The wire carries field ids. An application of the Rust SDK (`crates/client/shamir-client`) should not have to know that. An audit found (verify each point in the code first):

1. READS. Rows come back as tag 22 (field ids as keys, `SELECT *`) or tag 23 (output slots as keys, projections). The SDK names only tag 22, and only in `execute_with_touch` and cursors (`src/interner_cache/ops.rs`); tag 23 is never named. GOAL: every path that returns rows (execute, execute with grants, transactions, cursors, nested batches, for-each, receipts with rows, subscription pushes if they carry rows) can hand the application rows keyed by names: field names for full rows, the alias or field name the query declared for projections, at every nesting depth. An id the cache does not know leads to one refresh and then a typed error, never to a silent number.
2. WRITES. `execute_with_touch` does not touch, although its documentation says so; an application has to call `dump_repo`, `touch_fields` and `repo_scope` by hand. GOAL: one call registers unknown names and sends the batch, for every operation that carries field names (rows, set and update keys, conflict targets, index and schema paths, filters, ordering, grouping). A read that names a field nobody ever wrote must behave as the server intends (it matches nothing) and must not need write permission. Concurrent calls and a repository that was dropped and re-created under the same name work: on `dictionary_mismatch`, which means that nothing was executed, discard, dump again and retry once.
3. The low-level numeric calls stay available for the Node binding and for tools. The easy path is the one the guide shows.

The TypeScript client is getting the same behaviour in the worktree `ts-live-fix-2434` (`core/support/dictionary/numeric/`, uncommitted, read-only for you): use the same rules and the same error meaning.

`ops.rs` has 946 lines: split it before you add to it. Tests: unit tests for the naming and the retry; end-to-end tests in `crates/devtools/shamir-e2e` or next to the existing SDK tests against a real server for each path: write by name, read by name (full, projected, aliased, aggregated, nested), in a transaction, through a cursor. Documentation: the Rust client guide and its examples compile in the reader's head.

Not yours: transactions as an API, signing, sessions, password change, `crates/client/shamir-client/src/client/api/admin.rs` (other lanes), the wire, the other clients, `.github/**`, `scripts/ci/**`.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, npm/tsc/vitest builds and runs, WASM builds, e2e and integration harnesses, and any other command whose purpose is to build the project or run its tests. ALLOWED locally, scoped to the touched crates (plus dependents when a public signature changed): `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

Every cargo command goes through the machine-wide lock and the CPU cap given in the launch message, with `-j 1` (before the `--` of clippy) and `RUSTC_WRAPPER=` empty. Write its output to a log file OUTSIDE the repository and read the file; never pipe cargo output. A command that can take longer than ten minutes is started with the tool's `run_in_background: true` and you wait for its notification: never a bare `&`, never `sleep` polling. Never kill a process you did not start.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not push, do not open pull requests, do not start sub-agents.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed in the report with the reason.

For this lane: run `cargo fmt` for the touched crates and the layout gate; do NOT run clippy or check, the orchestrator compiles the merged branch. Hand-check the Rust code for everything the compiler would refuse.

Report: one standalone message in English: per item the public API (signature, file and line), the behaviour, the tests and why they fail without the change, what the documentation says now, the gates you ran, what is open. The owner has decided that all clients are kept complete: do not ask whether something should be added.
