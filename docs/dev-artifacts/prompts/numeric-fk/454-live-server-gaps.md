# Brief: LIVE-SERVER-GAPS (task #2454) - server defects that keep the live client tests red

The live TypeScript tests against a real server (task #2434) are down to failures whose cause is in the server. Found by reading and from the server log of the live run; confirm each before you change it.

## Goal

1. **A user without superuser rights cannot use the dictionaries.** `InternerDump` and `InternerTouch` count as administrative operations and are missing from `is_coarse_admin_gate_exempt` (`crates/server/shamir-server/src/engine/db_handler/handlers/admin.rs`; callers `repo_admin/execute.rs` and `tx_handlers.rs`), although the engine already checks Read or Write for each store (`admin_interner.rs`). Such a user cannot read data after a later grant and cannot write a field name that is new. Admit both operations through the coarse gate; the engine check stays the authority. Security: a dump shows field names only of stores the user may read; a touch needs Write, creates names only within the existing limits, and works the same alone, in a batch, nested and in an interactive transaction. Check that nothing else is admitted with them. Test with a real server and an ordinary user: read after a later grant, write of a new field, refusal without rights, no leak of names of a foreign repository.
2. **Reasons of a validator are lost.** `write_helpers.rs` turns the faults of a schema validator into one string and the wire carries only `validation`, also for foreign key and uniqueness violations of a schema. Separate fault codes for what a caller handles differently: `missing_required`, `type_mismatch`, `out_of_range`, `not_in_enum`, `wrong_length`, `too_short`, `too_long`, `null_not_allowed`, `bad_format`, `compare_violation`; schema violations arrive as the existing `fk_violation` and `unique_violation`; several faults in one write travel as the nested faults that `WireFault` provides for, with the field path. The live file `src/__tests__/ddl/e2e-schema-validators.test.ts` shows what a client needs.
3. `fk_requires_index` and `unique_requires_index` become codes of their own; the remedy (create an index) differs from every other refusal.
4. `drop_refused_fk` is mapped to the existing `still_referenced`.
5. `stddev` returns a decimal that a numeric row cannot represent (`numeric_row.rs`), so the query is refused. Find how the other aggregates with a fractional result travel and make `stddev` consistent with them; look for further aggregates and functions with the same fault.
6. A stored function that returns a map with a key that the dictionary does not know is refused with `unknown_field_id` (`query_value_to_dval` in `crates/engine/shamir-db/src/shamir_db/execute/core/helpers.rs`, task #2450). Do NOT change the rule; report how a caller gets such a result today, what an extension would cost (for example a result dictionary inside the reply), and what you recommend.

Fault codes: 60 to 84 exist; task #2335 takes the next free number (85) in another branch, so START AT 86 and leave 85 unused with a short note in your report. New codes are classified for retry in every client; none of these is retryable.

## Not yours

REST (#2431), logout (#2433), the nesting code (#2335), migration rights (#2449), the fence of stale dictionaries (#2446), `.github/**`.

Work from facts: read the code before you change it, and say so when a statement in this brief is wrong. Every client (Rust, TypeScript, Node, shell) gets a new capability in the same change; the wire dictionary, the shared vectors, the generated tables, the protocol pages and the guide follow. Every behaviour change has a test that fails without it; a server behaviour has a test over a real server in `crates/devtools/shamir-e2e`.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, npm/tsc/vitest builds and runs, WASM builds, e2e and integration harnesses, and any other command whose purpose is to build the project or run its tests. ALLOWED locally, scoped to the touched crates (plus dependents when a public signature changed): `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

Every cargo command goes through the machine-wide lock and the CPU cap given in the launch message, with `-j 3` (before the `--` of clippy) and `RUSTC_WRAPPER=` empty. Write its output to a log file OUTSIDE the repository and read the file; never pipe cargo output. A command that can take longer than ten minutes is started with the tool's `run_in_background: true` and you wait for its notification: never a bare `&`, never `sleep` polling. Never kill a process you did not start.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not push, do not open pull requests, do not start sub-agents.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed in the report with the reason.

For this lane: `cargo fmt` for the touched crates and the layout gate; do NOT run clippy or check, the orchestrator compiles the branch. In `crates/client/shamir-client-ts` you may run `npm ci` once, `npm run typecheck` and single vitest files, under the CPU cap of the launch message.

Report: one standalone message in English: what changed (file and line), the tests and why they fail without the change, wire changes, the commands you ran with their real results, what is not done, open doubts.
