# Brief 2476b: the library tests that failed on `db0d355f7`

Task #2476. Agent type: `sh`. Worktree: `next-ci-fixes`, at the head of `next-landing`. The CI run of `db0d355f7` had 15 library tests red on Ubuntu, 14 of them on Windows too. The job log lost the panic texts (fixed for the next run), so the cause has to come from reading. For each: the mechanism, whether the product or the test is wrong, the fix. Never weaken an assertion to get green; a product defect is fixed with a test of its own.

1. `shamir-lang` `compile_tests::mutation_predicates_reject_invalid_shapes_for_update_and_delete`, `diagnostic_tests::mutation_rejects_nullable_predicate_records_with_t001`; `shamir-wasm-host` `scalar_refs_tests::read_references_match_native_query_and_when_bytes_under_production_compile`: probably a parameter or local named `filter`, which is reserved now (`N002`). Search all sources of the language in tests, examples and docs for `map`, `filter`, `fold`, `sort_by`, `push`, `set_at`, `reverse`, `sort`, `keys` as names.
2. `shamir-wasm-host` `recursion::chain_tests::the_longest_admitted_chain_runs_on_both_tiers`: the compiler admits a call chain that then does not run, or the search finds a shorter one than 8. If the compile budget no longer covers the stack the engine needs, that is a product defect.
3. `shamir-sync` `pull_cap_tests` (two) and `shamir-server` `limits::pull_cap_tests` (two): `decode_pull` builds events with empty `table_incarnations`, the journal now has them.
4. `shamir-sync` `recovery_gap::consumer_tests` (three: `clean_reopen_allows_follower_at_head`, `cold_reopen_reconciles_events_for_consumer_and_supervisor`, `explicit_persisted_gap_stops_consumer_and_supervisor_but_not_beyond_h`): the fixture opens the same directory with a new catalogue, so the table may get another store id and count as replaced. Check that a real server restart keeps the id.
5. `shamir-sync` `follower_loop::tests::hostile_input::pull_body_tests::hostile_pull_bodies_never_advance_the_bookmark` and (Ubuntu only) `replication_seed::tests::retention_resume_tests::delayed_seed_resume_survives_a_source_retention_advance`, which had never run before.
6. `shamir-server` `backup_online::restore::renamed_before_backup_tests::entries_without_an_incarnation_follow_a_rename`: journal entries of an older format after a rename. A restore that loses or misplaces rows is a product defect.
7. `a_cancelled_backup_stops_waiting_for_the_data` was fixed already (`migration-history` lane): confirm by reading.

Then look for the same mistakes in the integration tests of the changed crates and in tests merged since `db0d355f7`, which have not run yet (renames, held repositories, read cache, table identity, subscriptions, client outcome, schema literals).

Sibling lanes work on: writing batches and interrupted changes, schema constraints, counts and caches, stream rights, Node client. Do not touch their product code; name what you find there.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

