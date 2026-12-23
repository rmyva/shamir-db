# Brief 2476: failures of the first full run of the second landing

Task #2476. Agent type: `sh`. Worktree: `next-ci-fixes`, at the head of `next-landing`. The run tested an older revision (`33694596b`); the logs are named in your task message. For each failure decide first whether the test or the product is wrong. A test that pinned behaviour a lane changed on purpose gets the new expectation; the lanes' briefs in this folder say what was intended. Never weaken a test to make it pass.

**Do not compile (Linux and Windows):**
1. `shamir-sync` `replication_seed/tests/retention_resume_tests.rs` near 323: `Batch::query` takes no `Query`; use the fallible entry.
2. `replication_seed/tests/disk_export_tests.rs` near 245: `export` has a fifth argument, the hold hours.
3. `shamir-server` `db_handler/tests/handlers/activity/operator_status_tests.rs` near 347: `journal` has seven entries now.
Look for other Unix-only tests (`cfg(unix)`) of the merged lanes with the same kind of mistake: they are not compiled on the developers' machine.

**Integration tests, Ubuntu:**
4. `shamir-db::schema_ddl stamping::declarative_schema_create_table_e2e::foreign_key_of_a_new_table_needs_manage_and_an_index_on_the_parent` (347) and `fk::declarative_schema_fk_parent_guard_e2e::a_referenced_table_is_neither_renamed_nor_dropped` (130): a child row is refused with `FkViolation` although its parent row exists. Both tests are new with the lane create-table-schema and never ran before. This may be a real defect of foreign keys given with `create_table` (field ids of the parent, its dictionary, or the index): find the mechanism before you touch anything.
5. `retention_ddl::retention_follows_a_renamed_table` (351): `rename_table: NotFound("Table 'users' not found")`.
6. `shamir-server::admin logical_import::refusals::empty_existing_target_is_preserved_until_publish` (156): the published directory has mode 0700, the test expects the 0755 of the existing target. The lane offline-commands made staging private; decide which mode a published data directory should have and say why.
7. `shamir-server::misc`: `create_scram_user_with_invalid_precis_name_rejected` and `unsupported_query_version_rejected_before_db_work` expect `invalid_request`, the codes are their own now; `read_op_passes_without_hmac` reads without a declared dictionary.
8. `shamir-e2e::matrix ops::session::session_end::logout_ends_the_family_and_leaves_the_other_sessions` (124): `PrimaryLoginRequired` on reconnect, probably because `close` ends the session now.
9. `shamir-e2e::matrix numeric::subscription::raw_mixed_named_and_numeric_profiles_stay_immutable`: hangs; its own watchdog fires after 60 s and the test still does not end for 600 s. Fix the cause and the hang after the watchdog.

**Live Node, `tests/e2e`:**
10. `11-buffer-config.test.js` (7 tests) and `19-rename-describe.test.js` (`describe_table: all 11 fields`): `buffer_config_no_effect`. Since the lane buffer-config a repository made by CREATE REPO has no buffer; only `default.main` has one. The other two failures of that run are fixed already.

The same behaviour changes reach other suites: search the Rust, TypeScript and Node tests for the same assumptions (a read without a dictionary, `close` that leaves the session, `invalid_request` for the new codes, a buffer setting on a created repository) and fix those too.

Sibling lanes: `client-parity` and `named-removal` edit `tests/e2e/tests/16-replication.test.js`, live suites and wire preflight; `migration-history`, `replication-identity`, `shlang-strings`. Keep edits in shared test files small.


## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

