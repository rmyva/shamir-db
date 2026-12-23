Lane of the field-id wire program on the fork-only integration branch numeric-fk-int-2210 (numeric FieldId/OpSlot/ScopeTable wire; oracle docs docs/dev-artifacts/design/field-id-wire.md, field-id-dictionary-delivery.md; read the sections your task names). THIS worktree is based on the integration head, which compiles and passes fmt and clippy -D warnings --all-targets on Windows and Linux. EVIDENCE: the first full-tier GitHub CI run of this branch: lib tests 442 of 13409 failed and integration 294 of 1698 failed on Linux (Windows has the same classes). The classes below are cut from that log. You cannot execute anything (builds, tests, cargo, npm, tsc, vitest are banned for you): you work from source, the design and the excerpts; the orchestrator runs the gates and may run narrow tests. OWNER DECISIONS (binding): backward compatibility may be broken freely; the Rust numeric codec and DTOs under crates/query/shamir-query-types are authoritative; adapt implementation AND tests; decide per class whether the TEST is stale (named-surface assumption, fixture, missing scope/dictionary, old error name) or the PRODUCTION code is wrong, and say which in the report; never weaken an assertion; never delete a test to get green (a test of retired behaviour is rewritten to assert the NEW behaviour, for example the typed refusal); never raise a timeout to hide a hang; token clients/servers/API tokens are removed completely. KNOWN SHARED CLASSES that are NOT yours (another lane fixes them in production code; skip those tests and list them in your report): (1) every failure whose message says `admin reply field '...': is a map` or `must refuse its map-valued reply` (lane mapres implements map-valued results in the client); (2) failures of guest/shamir procedures `wire identifier must use an u...` or `shamir_call` (lane hostad). FILE OWNERSHIP: the WRITE SET of your brief is the only thing you may edit; everything else is read-only; other lanes run in parallel on disjoint write sets; if you need a change outside your write set, say so in the final report. FINAL REPORT: per class the root cause (test stale or production wrong), the fix with file:line, and what remains open.
LANE dblib - shamir-db lib tests
SCOPE: 71 failing tests in your area, of which 21 are the map-valued class that is not yours.
FAILING CLASSES (panic text and panic site per class; the first 8 test names per class):
- CLASS (3 test(s)): panic text begins: no entry found for key
    - shamir_db::tests::ddl_contracts::hybrid_repo::index_persistence_tests::hybrid_repo_index_genuinely_usable_post_restart  [panic site crates/engine/shamir-db/src/shamir_db/tests/ddl_contracts/hybrid_repo/index_persistence_tests.rs:115]
    - shamir_db::tests::ddl_contracts::hybrid_repo::index_persistence_tests::hybrid_repo_index_stays_usable_across_two_restarts  [panic site crates/engine/shamir-db/src/shamir_db/tests/ddl_contracts/hybrid_repo/index_persistence_tests.rs:298]
    - shamir_db::tests::ddl_contracts::schema_migrations::function_family::admission_tests::bind_on_a_populated_table_is_deferred_without_binding_or_history_changes  [panic site crates/engine/shamir-db/src/shamir_db/tests/ddl_contracts/schema_migrations/function_family/admission_tests.rs:236]
- CLASS (1 test(s)): panic text begins: called `Option::unwrap()` on a `None` value
    - shamir_db::tests::ddl_contracts::schema_migrations::function_family::admission_tests::plan_shows_declared_dependents_and_apply_refuses_unresolved_endpoint  [panic site crates/engine/shamir-db/src/shamir_db/tests/ddl_contracts/schema_migrations/function_family/admission_tests.rs:169]
- CLASS (2 test(s)): panic text begins: the fence is acquired: Internal("encode schema migration event: CreateIndexOp requires numeric wire 
    - shamir_db::tests::ddl_contracts::schema_migrations::resume::resume_crash_tests::crash_after_index_effect_before_completion_resumes_without_replaying  [panic site crates/engine/shamir-db/src/shamir_db/tests/ddl_contracts/schema_migrations/resume/helpers.rs:337]
    - shamir_db::tests::ddl_contracts::schema_migrations::resume::resume_crash_tests::crash_between_operations_resumes_completed_op_without_replay_and_runs_the_next  [panic site crates/engine/shamir-db/src/shamir_db/tests/ddl_contracts/schema_migrations/resume/helpers.rs:337]
- CLASS (1 test(s)): panic text begins: list_subscriptions keeps its named direct record
    - shamir_db::execute::replication_seed::tests::lifecycle::numeric_status_emits_typed_id8_and_delegates_other_ops  [panic site crates/engine/shamir-db/src/shamir_db/execute/replication_seed/tests/lifecycle.rs:873]
- CLASS (1 test(s)): panic text begins: expected a direct record for alias status
    - shamir_db::execute::replication_seed::tests::lifecycle::status_named_bytes_empty_match_list_and_freeze_the_envelope  [panic site crates/engine/shamir-db/src/shamir_db/execute/replication_seed/tests/lifecycle.rs:471]
- CLASS (1 test(s)): panic text begins: numeric list encode: Syntax("DVal requires numeric wire encoding")
    - shamir_db::execute::reply_carrier::tests::slot_tests::multiple_aliases_keep_status_and_list_in_their_own_carriers  [panic site crates/engine/shamir-db/src/shamir_db/execute/admin_db/reply_carrier/tests/slot_tests.rs:258]
- CLASS (1 test(s)): panic text begins: seed insert under the fixed actor: QueryError { alias: "0", message: "Validation error: execute_inse
    - shamir_db::shamir_db::db::db_gateway::db_gateway_request_tests::facade_executes_numeric_guest_batch_and_decodes_response  [panic site crates/engine/shamir-db/src/shamir_db/shamir_db/db/../../tests/gateway/db_gateway_request_tests.rs:373]
- CLASS (1 test(s)): panic text begins: drop ack payload should be [existed], got [String("orphan"), Bool(true)]
    - shamir_db::shamir_db::tests::catalogue::lifecycle::drop_ack_tests::rv_db_55b0a5d9_admin_if_exists_second_drop_reports_false  [panic site crates/engine/shamir-db/src/shamir_db/shamir_db/tests/catalogue/lifecycle/drop_ack_tests.rs:76]
- CLASS (1 test(s)): panic text begins: parent update must succeed while the child is fenced: QueryError { alias: "0", message: "repo scope 
    - shamir_db::shamir_db::tests::catalogue::rename_walk_tests::parent_update_and_delete_succeed_while_child_rename_in_doubt  [panic site crates/engine/shamir-db/src/shamir_db/shamir_db/tests/catalogue/rename_walk_tests.rs:160]
- CLASS (1 test(s)): panic text begins: expected admin result array
    - shamir_db::shamir_db::tests::keyset_safe_write_barrier_tests::keyset_safe_true_for_empty_table_after_set_table_schema  [panic site crates/engine/shamir-db/src/shamir_db/shamir_db/tests/keyset_safe_write_barrier_tests.rs:86]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed left: Some(String("dupe_ignore")) right: Some(Bool(false))
    - shamir_db::tests::core::ddl_namespace_lock_tests::concurrent_create_table_serializes_duplicate_and_if_not_exists  [panic site crates/engine/shamir-db/src/shamir_db/tests/core/ddl_namespace_lock_tests.rs:157]
- CLASS (1 test(s)): panic text begins: chown to a numeric id with no resolver installed must still succeed: QueryError { alias: "", message
    - shamir_db::tests::access::meta_refusals::admin_access_validation_tests::chown_to_nonexistent_user_succeeds_without_resolver  [panic site crates/engine/shamir-db/src/shamir_db/tests/access/meta_refusals/admin_access_validation_tests.rs:148]
- CLASS (1 test(s)): panic text begins: assertion failed: error.to_string().contains("interner_quota_exceeded")
    - shamir_db::tests::core::interner_ops_tests::repo_registration_limits_are_load_bearing  [panic site crates/engine/shamir-db/src/shamir_db/tests/core/interner_ops_tests.rs:190]
- CLASS (1 test(s)): panic text begins: Admin actor chowning a resource to System must succeed: QueryError { alias: "", message: "admin repl
    - shamir_db::tests::access::meta_refusals::admin_access_validation_tests::chown_to_system_by_admin_actor_succeeds  [panic site crates/engine/shamir-db/src/shamir_db/tests/access/meta_refusals/admin_access_validation_tests.rs:351]
- CLASS (1 test(s)): panic text begins: System actor chowning a resource to System must succeed: QueryError { alias: "", message: "admin rep
    - shamir_db::tests::access::meta_refusals::admin_access_validation_tests::chown_to_system_by_system_actor_succeeds  [panic site crates/engine/shamir-db/src/shamir_db/tests/access/meta_refusals/admin_access_validation_tests.rs:305]
- CLASS (1 test(s)): panic text begins: expected bool at slot 0, got Some(String("racerepo"))
    - shamir_db::tests::core::execute_tests::concurrent_create_repo_if_not_exists_is_consistent  [panic site crates/engine/shamir-db/src/shamir_db/tests/core/execute_tests.rs:56]
- CLASS (1 test(s)): panic text begins: name_idx must survive restart (hybrid mirrors __info__ durably), got: List([Map({"path": List([Int(1
    - shamir_db::tests::ddl_contracts::hybrid_repo::restart_persistence_tests::hybrid_repo_config_survives_restart_but_data_is_ephemeral  [panic site crates/engine/shamir-db/src/shamir_db/tests/ddl_contracts/hybrid_repo/restart_persistence_tests.rs:193]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed: builtin functional index should find 'Alice' after reopen left: 2 
    - shamir_db::tests::core::user_scalar_tests::builtin_functional_index_survives_reopen  [panic site crates/engine/shamir-db/src/shamir_db/tests/core/user_scalar_tests.rs:366]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed: built-in strings/lower should resolve: lower('ALICE')='alice' matc
    - shamir_db::tests::core::user_scalar_tests::builtin_scalar_resolves_with_empty_user_layer  [panic site crates/engine/shamir-db/src/shamir_db/tests/core/user_scalar_tests.rs:675]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed left: String("pub_a") right: Array([String("pub_a")])
    - shamir_db::tests::ddl_contracts::replication::publication_subscription_tests::create_publication_then_list_contains_it  [panic site crates/engine/shamir-db/src/shamir_db/tests/ddl_contracts/replication/publication_subscription_tests.rs:44]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed: one declaration-order payload member left: 2 right: 1
    - shamir_db::tests::ddl_contracts::replication::publication_subscription_tests::drop_publication_and_subscription_remove_from_list  [panic site crates/engine/shamir-db/src/shamir_db/tests/ddl_contracts/replication/helpers.rs:28]
- CLASS (1 test(s)): panic text begins: error should mention missing_required, got: Query '0' failed: Validator rejected: 0/[1]: 6
    - shamir_db::tests::ddl_contracts::hybrid_repo::validator_tests::hybrid_repo_validator_genuinely_enforces_post_restart  [panic site crates/engine/shamir-db/src/shamir_db/tests/ddl_contracts/hybrid_repo/validator_tests.rs:118]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed: expected 1 record where my_upper(name) == 'ALICE' left: 2 right: 1
    - shamir_db::tests::core::user_scalar_tests::trusted_pure_scalar_backs_functional_index  [panic site crates/engine/shamir-db/src/shamir_db/tests/core/user_scalar_tests.rs:230]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed: expected 1 record: my_reverse('ecila')='alice' matches name='alice
    - shamir_db::tests::core::user_scalar_tests::user_scalar_in_where_filter  [panic site crates/engine/shamir-db/src/shamir_db/tests/core/user_scalar_tests.rs:136]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed: user-scalar functional index should find 'alice' after re-register
    - shamir_db::tests::core::user_scalar_tests::user_scalar_index_works_after_re_register  [panic site crates/engine/shamir-db/src/shamir_db/tests/core/user_scalar_tests.rs:574]
- CLASS (1 test(s)): panic text begins: the owner's apply of a valid migration is admitted and executes: QueryError { alias: "", message: "I
    - shamir_db::tests::ddl_contracts::schema_migrations::apply::apply_execution_tests::apply_runs_a_multi_operation_migration_journals_the_full_sequence_and_creates_the_objects  [panic site crates/engine/shamir-db/src/shamir_db/tests/ddl_contracts/schema_migrations/apply/apply_execution_tests.rs:60]
FAILING TESTS WITHOUT A CAPTURED PANIC LINE (42; usually a consequence of another test, a timeout or a runtime-job panic; find the cause from the source):
    - shamir_db::execute::replication_seed::tests::lifecycle::numeric_fallback_classifies_rows_and_refuses_unmodelled_records
    - shamir_db::execute::replication_seed::tests::lifecycle::numeric_rows_equal_the_named_rows_reader_decode
    - shamir_db::execute::replication_seed::tests::lifecycle::status_bookmark_overflow_pins_big_decimal_and_nil_next
    - shamir_db::execute::replication_seed::tests::lifecycle::status_fallback_freezes_read_back_record_bytes
    - shamir_db::execute::replication_seed::tests::lifecycle::status_multi_stream_emits_one_row_per_resolving_stream
    - shamir_db::execute::replication_seed::tests::lifecycle::status_named_bytes_repository_row_side_by_side_with_list
    - shamir_db::execute::replication_seed::tests::quarantine_reads_tests::t3_describe_and_status_stay_readable
    - shamir_db::execute::tests::functional_index_migration_tests::migration_applies_all_four_admitted_ops_and_serves_lookups
    - shamir_db::execute::tests::functional_index_migration_tests::migration_checksum_matches_builder_reverse_dictionary
    - shamir_db::shamir_db::access::batch_gate::tests::meta_update_tests::function_chmod_does_not_restore_owner_from_concurrent_chown
    - shamir_db::shamir_db::access::batch_gate::tests::meta_update_tests::function_chmod_rechecks_manage_after_concurrent_admin_chown
    - shamir_db::shamir_db::access::batch_gate::tests::meta_update_tests::function_chown_rechecks_manage_after_concurrent_owner_chown
    - shamir_db::shamir_db::tests::function_facade::ddl::authorization_tests::former_owner_alter_is_denied_after_admin_chown_while_waiting
    - shamir_db::shamir_db::tests::function_facade::ddl::authorization_tests::former_owner_drop_is_denied_after_admin_chown_while_waiting
    - shamir_db::shamir_db::tests::function_facade::ddl::authorization_tests::former_owner_rename_is_denied_after_admin_chown_while_waiting
    - shamir_db::shamir_db::tests::keyset_safe_write_barrier_tests::keyset_safe_true_for_empty_table_after_add_schema_rule
    - shamir_db::shamir_db::tests::keyset_safe_write_barrier_tests::set_table_schema_ddl_acquires_unique_write_barrier
    - shamir_db::tests::access::meta_refusals::admin_access_validation_tests::chgrp_to_existing_group_succeeds
    - shamir_db::tests::access::meta_refusals::admin_access_validation_tests::chgrp_to_none_clears_unconditionally
    - shamir_db::tests::access::meta_refusals::admin_access_validation_tests::chown_to_existing_user_succeeds_with_resolver
    - shamir_db::tests::access::meta_refusals::meta_read_refusal_tests::get_buffer_config_owner_sees_seeded_config
    - shamir_db::tests::ddl_contracts::replication::resync_quarantine_tests::resync_marking_keeps_bound_destinations_blocked_without_profile
    - shamir_db::tests::ddl_contracts::replication::resync_quarantine_tests::resync_required_round_trips_through_status_and_list_then_refuses_recovery
    - shamir_db::tests::ddl_contracts::schema_migrations::journal::control_integrity_tests::control_generation_drift_fails_the_database_closed_after_a_restart
    - shamir_db::tests::ddl_contracts::schema_migrations::journal::control_integrity_tests::control_sequence_drift_fails_the_database_closed_after_a_restart
    - shamir_db::tests::ddl_contracts::schema_migrations::journal::control_integrity_tests::deleted_started_event_row_fails_the_owned_fence_closed_after_a_restart
    - shamir_db::tests::ddl_contracts::schema_migrations::journal::control_integrity_tests::physically_deleted_control_row_fails_the_database_closed_with_started_event_remaining
    - shamir_db::tests::ddl_contracts::schema_migrations::journal::control_integrity_tests::retyped_control_row_fails_the_database_closed_with_started_event_remaining
    - shamir_db::tests::ddl_contracts::schema_migrations::journal::isolation_tests::corrupted_event_of_one_database_fails_it_closed_and_never_blocks_another_database
    - shamir_db::tests::ddl_contracts::schema_migrations::journal::lifecycle_refusal_tests::rename_and_drop_are_refused_under_a_live_gate_then_admitted_after_release
    - shamir_db::tests::ddl_contracts::schema_migrations::journal::lifecycle_refusal_tests::rename_and_drop_of_an_in_doubt_database_are_refused_and_identity_and_journal_survive
    - shamir_db::tests::ddl_contracts::schema_migrations::journal::system_metadata_tests::applied_tail_seeds_fence_without_entering_operation_recovery
    - shamir_db::tests::ddl_contracts::schema_migrations::resume::resume_fence_tests::takeover_fences_the_stale_runner_generation
    - shamir_db::tests::ddl_contracts::schema_migrations::resume::resume_in_doubt_restart_tests::restart_with_a_durable_in_doubt_tail_reports_reason_and_index_and_refuses_replay
    - shamir_db::tests::ddl_contracts::schema_migrations::resume::resume_status_tests::status_reports_in_doubt_reason_for_unresolved_migration
    - shamir_db::tests::ddl_contracts::schema_migrations::status_plan::binding_scope_tests::bound_validator_registration_refuses_fenced_binding_holders
    - shamir_db::tests::ddl_contracts::schema_migrations::status_plan::binding_scope_tests::rename_rekey_fault_reserves_the_new_identity_alone
    - shamir_db::tests::ddl_contracts::schema_migrations::status_plan::binding_scope_tests::stale_reverse_rows_neither_block_a_replace_nor_admit_a_bound_one
    - shamir_db::tests::ddl_contracts::schema_migrations::status_plan::catalogue_lifecycle_tests::foreign_admin_mutations_apply_to_free_targets_even_when_serving_is_fenced
    - shamir_db::tests::ddl_contracts::schema_migrations::status_plan::catalogue_lifecycle_tests::foreign_admin_mutations_refuse_reserved_live_and_in_doubt_targets
WRITE SET: crates/engine/shamir-db/src/** (tests and, when proven, production code) EXCEPT the guest gateway module db_gateway and its direct neighbours, which lane hostad owns. Siblings: englib owns crates/engine/shamir-engine*.
MUST STAY GREEN: clippy -D warnings --all-targets on every crate you touch (the orchestrator runs it): no unused imports, no dead code after you delete or replace a helper; every file under 1000 lines; every touched folder at most 7 direct entries.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane `cargo` itself is blocked; the ONLY compile access is the command `lanegate <crate> [<crate> ...]` (fmt + clippy -D warnings --all-targets + layout for the crates you touched, serialized through the machine-wide queue; it may wait in the queue and run 10-40 minutes: run it in the foreground and wait for it, do not start cargo any other way). When your edits are complete run `lanegate` once, fix EVERY error it prints, run it again until it prints fmt_rc=0, clippy_rc=0 and layout_rc=0 (a failing layout check on a folder you did not touch is pre-existing: say so), and only then write the final report. Never run any test, build, tsc or vitest. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
