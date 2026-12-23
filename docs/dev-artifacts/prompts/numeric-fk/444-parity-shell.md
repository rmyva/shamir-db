# Brief: CLIENT-PARITY shell (task #2444)

The shell is the tool of a person who operates the server; it uses the Rust client in your base (names, transactions, superuser, signing).

The owner's rule of 22.12: every client offers every capability of the server. Start with your own table: each `DbRequest`, each `BatchOp`, each option and limit of the server against this client (`docs/guide-docs/guide/client-matrix.md` is the public form of it), and close what is missing. The list below comes from an audit of the morning of 22.12; other lanes have closed parts of it since, so check each point first. `client-matrix.md` and the page of this client are true when you finish. Tests for each capability; live tests against a real server where the client has a live suite, written now and run by CI.

## Goal

1. Users: create, drop, superuser, replicator, roles, groups and membership.
2. Operation: cancel of requests, transactions and cursors, shape statistics, DDL operation status, retention and purge.
3. Data and catalogue: query with a filter, order and limit; insert, update, delete; create, rename and drop of databases, repositories, tables and indexes; functions and validators (create from a file, check, replace, export, drop); application schema migrations (plan, apply, status) from a file; replication DDL.
4. The conventions of the shell hold: a change needs confirmation or `--yes`, what destroys data says exactly what is lost before it asks, secrets never appear in arguments, output is stable in the machine format and readable for people, exit codes follow the existing table. A query, record or migration is read from a file or standard input in one documented text form; build requests with the query builder, never by hand.
5. `parser/grammar.rs` and `parser/dispatch.rs` are shared by everything: split by topic first. The help is generated from or checked against the grammar, so that it cannot drift.

## Not yours

REST (#2431), the recovery command of the administrator (#2452), the server beyond the shell, the clients (report a gap of the Rust client instead of working around it), `.github/**`.

Work from facts: read the code before you change it, and say so when a statement in this brief is wrong. Every client (Rust, TypeScript, Node, shell) gets a new capability in the same change; the wire dictionary, the shared vectors, the generated tables, the protocol pages and the guide follow. Every behaviour change has a test that fails without it; a server behaviour has a test over a real server in `crates/devtools/shamir-e2e`.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, npm/tsc/vitest builds and runs, WASM builds, e2e and integration harnesses, and any other command whose purpose is to build the project or run its tests. ALLOWED locally, scoped to the touched crates (plus dependents when a public signature changed): `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

Every cargo command goes through the machine-wide lock and the CPU cap given in the launch message, with `-j 3` (before the `--` of clippy) and `RUSTC_WRAPPER=` empty. Write its output to a log file OUTSIDE the repository and read the file; never pipe cargo output. A command that can take longer than ten minutes is started with the tool's `run_in_background: true` and you wait for its notification: never a bare `&`, never `sleep` polling. Never kill a process you did not start.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not push, do not open pull requests, do not start sub-agents.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed in the report with the reason.

For this lane: `cargo fmt` for the touched crates and the layout gate; do NOT run clippy or check, the orchestrator compiles the branch. In `crates/client/shamir-client-ts` you may run `npm ci` once, `npm run typecheck` and single vitest files, under the CPU cap of the launch message.

Report: one standalone message in English: what changed (file and line), the tests and why they fail without the change, wire changes, the commands you ran with their real results, what is not done, open doubts.
