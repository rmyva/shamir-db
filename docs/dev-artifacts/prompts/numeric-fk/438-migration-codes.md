# Brief: MIGRATION-CODES (task #2438) - every schema-migration refusal has its own code again

With the numeric wire (PR 714) errors travel as a numeric `WireFault` code without text. Nine different refusals of the application schema migrations were folded into the one code 22, `table_migrating` (`crates/server/shamir-server/src/engine/db_handler/repo_admin/support/wire_faults.rs`, `fault_code`): `schema_migration_in_progress`, `_in_doubt`, `_checksum_mismatch`, `_gap`, `_predecessor_mismatch`, `_follower_read_only`, `_durability_unavailable`, `_postcondition_failed`, `_identity_mismatch`. An application can no longer tell "your file was edited after it was applied" from "another migration is running". The clients still contain logic and live tests that branch on the old codes, and it cannot work.

## Goal

1. Each of the nine gets its own stable numeric code, appended to the closed code space (never reuse or renumber), with the stable text name it had before. `table_migrating` stays for the table freeze only. Look for other refusals of the same feature that end in the generic `invalid_request` although a client must react to them (for example `schema_migration_operation_deferred`), and give them a code too, with a reason; do not widen beyond schema migrations.
2. Choose for each code whether it is retryable, from what the server really does, and use the same table in every client: Rust SDK, TypeScript, Node wrapper. The tables must not be able to drift: the tests that compare them with the Rust enum cover the new codes.
3. The numeric detail members a client needs to act (for example which version or position is affected), if the fault structure already has room for them by its rules; no free text and no user data on the wire. If it has no room, say so and leave it.
4. `ApplicationMigrationClient` in TypeScript, the Rust migration client and the shell use the specific codes: drift, in doubt, wrong database, predecessor and gap are reported as what they are, never as a generic `server` error.
5. Wire dictionary, generated TypeScript ids, shared vectors, snapshots of the scanners and the protocol pages follow, by the rules of those files. The runbook in `07-operations.md` names the code for each situation.

Tests: every server label maps to its own code and back; each client maps the code to its typed error; an end-to-end Rust test for at least checksum mismatch, in doubt and identity mismatch reads the specific code over the wire. The live tests in `tests/e2e/tests/22-schema-migration.test.js` and the TypeScript `e2e-schema-migrations.test.ts` expect the old specific codes: they should pass unchanged as far as codes are concerned; do not edit them, but list every assertion in them that cannot hold (for example one that expects server prose).

## Not yours

The lowering and the dictionary code of the TypeScript client (`core/support/dictionary`, `wire-dict/adapters`), session code, `js/wrapper.js` beyond its code table, `.github/**`, `scripts/ci/**`: other lanes edit them. Keep edits narrow and do not reformat.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, npm/tsc/vitest builds and runs, WASM builds, e2e and integration harnesses, and any other command whose purpose is to build the project or run its tests. ALLOWED locally, scoped to the touched crates (plus dependents when a public signature changed): `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

Every cargo command goes through the machine-wide lock and the CPU cap given in the launch message, with `-j 1` (before the `--` of clippy) and `RUSTC_WRAPPER=` empty. Write its output to a log file OUTSIDE the repository and read the file; never pipe cargo output. A command that can take longer than ten minutes is started with the tool's `run_in_background: true` and you wait for its notification: never a bare `&`, never `sleep` polling. Never kill a process you did not start.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not push, do not open pull requests, do not start sub-agents.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed in the report with the reason.

For this lane: run `cargo fmt` for the touched crates and the layout gate; do NOT run clippy or check, the orchestrator compiles the branch. In `crates/client/shamir-client-ts` you may run `npm ci` once, `npm run typecheck` and single vitest files, under the CPU cap of the launch message.

Report: one standalone message in English: the table of codes (number, name, retryable, when it is sent), the changes (file and line), the tests and why they fail without the change, the assertions of the live tests that cannot hold, the gates you ran, what is open.
