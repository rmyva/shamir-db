Lane R7 (numeric-only program): investigate and fix the failing SHELL integration tests of shamir-server tests/admin, on this worktree (base numeric-cutover-int-2210).

CI (PR 711 full run) shows these tests failing; the test harness hides the shell's own error (it prints only `shell command failed (exit code only)` from crates/server/shamir-server/tests/admin/shell/state_data/common.rs:74, `connect: expected success` with exit code 5 from tests/admin/shell/secure_transports/capture.rs:239, and a runtime job panic from tests/admin/shell/core/runtime.rs:119). They are NOT the generic `decode response: missing field kind` class (lane R6b migrated those helpers already); the cause is unknown: it can be a stale fixture OR a real defect in the shell production code that lane B6 changed (shell network legs numeric, typed id8 projection, the status printer map_ping_reply made cfg(test), token connect in crates/server/shamir-server/src/shell/connect/token.rs and scram.rs).

Failing tests:
shamir-server::admin shell::commands::state::state_projection_tests::typed_id8_and_named_replies_render_identical_subscription_output
shamir-server::admin shell_tests::access_activity_parked_cancel::parked_request_is_cancelled_through_the_shell
shamir-server::admin shell_tests::maintenance_migrations::schema_migration_status_reports_an_applied_migration
shamir-server::admin shell_tests::maintenance_versions::identity_mismatch_is_not_an_empty_journal
shamir-server::admin shell_tests::refusals::shell_token_commands_outside_subset_never_dial
shamir-server::admin shell_tests::secure_transports::listeners::shell_secure_https_and_token_wss_catalogue
shamir-server::admin shell_tests::secure_transports::listeners::shell_token_db_list_requires_unscoped_token_with_root_list
shamir-server::admin shell_tests::secure_transports::misclassified::shell_token_wss_rest_only_token_channel_denied
shamir-server::admin shell_tests::secure_transports::profile_probes::shell_token_env_var_used_by_token_transport_only
shamir-server::admin shell_tests::secure_transports::server_perimeter::server_refuses_describe_repo_on_token_transports
shamir-server::admin shell_tests::state_data_token_subset::token_database_read_table_unavailable
shamir-server::admin shell_tests::state_data_token_subset::token_data_head_credential_reflection_fails_closed
shamir-server::admin shell_tests::state_data_token_subset::token_subset_zero_dial_proven_by_relay_counter

Method: read each test and the shell code path it drives to find the real cause (what does the shell dial and send, what does the server answer, which step returns the non-zero exit code; make the test harness surface the shell's stderr in its assertion message if that helps future diagnosis, additive only). Then fix at the owning layer: a stale fixture in the test; a production defect in the shell/client code (state it clearly in the report with file:line and the failing input). Never weaken an assertion, never skip a test. Token login paths are scheduled for removal before 0.1.0 but must be correct until then. The typed_id8_and_named_replies_render_identical_subscription_output test: its subject is a named-reply round trip that no longer exists; convert it to the typed id8 projection only (named half deleted) if the named half cannot exist any more. Write set: crates/server/shamir-server/tests/admin/shell/**, src/shell/** (production, only for a proven defect). Do not touch the outer envelope or SCRAM code. No new dependencies.

Report (max 15 lines): per failing test the real cause, files changed, production defects found (file:line), crates to gate (shamir-server).

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
