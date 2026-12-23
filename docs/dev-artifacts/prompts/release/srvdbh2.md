Lane of the field-id wire program on the fork-only integration branch numeric-fk-int-2210 (numeric FieldId/OpSlot/ScopeTable wire; oracle docs docs/dev-artifacts/design/field-id-wire.md, field-id-dictionary-delivery.md; read the sections your task names). THIS worktree is based on the integration head, which compiles and passes fmt and clippy -D warnings --all-targets on Windows and Linux. EVIDENCE: the first full-tier GitHub CI run of this branch: lib tests 442 of 13409 failed and integration 294 of 1698 failed on Linux (Windows has the same classes). The classes below are cut from that log. You cannot execute anything (builds, tests, cargo, npm, tsc, vitest are banned for you): you work from source, the design and the excerpts; the orchestrator runs the gates and may run narrow tests. OWNER DECISIONS (binding): backward compatibility may be broken freely; the Rust numeric codec and DTOs under crates/query/shamir-query-types are authoritative; adapt implementation AND tests; decide per class whether the TEST is stale (named-surface assumption, fixture, missing scope/dictionary, old error name) or the PRODUCTION code is wrong, and say which in the report; never weaken an assertion; never delete a test to get green (a test of retired behaviour is rewritten to assert the NEW behaviour, for example the typed refusal); never raise a timeout to hide a hang; token clients/servers/API tokens are removed completely. KNOWN SHARED CLASSES that are NOT yours (another lane fixes them in production code; skip those tests and list them in your report): (1) every failure whose message says `admin reply field '...': is a map` or `must refuse its map-valued reply` (lane mapres implements map-valued results in the client); (2) failures of guest/shamir procedures `wire identifier must use an u...` or `shamir_call` (lane hostad). FILE OWNERSHIP: the WRITE SET of your brief is the only thing you may edit; everything else is read-only; other lanes run in parallel on disjoint write sets; if you need a change outside your write set, say so in the final report. FINAL REPORT: per class the root cause (test stale or production wrong), the fix with file:line, and what remains open.
LANE srvdbh2 - shamir-server lib tests, db_handler policy, receipts, misc and handlers groups
SCOPE: 94 failing tests in your area, of which 1 are the map-valued class that is not yours.
FAILING CLASSES (panic text and panic site per class; the first 8 test names per class):
- CLASS (3 test(s)): panic text begins: assertion `left == right` failed left: "validation" right: "invalid_request"
    - engine::db_handler::tests::handlers::activity::operator_status_tests::status_refuses_when_the_result_cap_is_exceeded  [panic site crates/server/shamir-server/src/engine/db_handler/tests/handlers/activity/operator_status_tests.rs:248]
    - engine::db_handler::tests::policy::limits::server_result_enforcement_tests::server_result_enforcement_cumulative_silent_reads_abort_before_commit  [panic site crates/server/shamir-server/src/engine/db_handler/tests/policy/limits/server_result_enforcement_tests.rs:209]
    - engine::db_handler::tests::receipts::subscription_oracles::ack_limit_tests::ack_one_byte_over_the_measured_limit_refuses_and_cleans_every_reservation  [panic site crates/server/shamir-server/src/engine/db_handler/tests/receipts/subscription_oracles/ack_limit_tests.rs:235]
- CLASS (3 test(s)): panic text begins: assertion failed: matches!(response, DbResponse::Error { ref fault } if fault.code == shamir_query_t
    - engine::db_handler::tests::handlers::activity::read_outcome_audit_tests::create_cursor_refusal_emits_security_event  [panic site crates/server/shamir-server/src/engine/db_handler/tests/handlers/activity/read_outcome_audit_tests.rs:607]
    - engine::db_handler::tests::handlers::activity::read_outcome_audit_tests::fetch_next_registry_refusal_emits_security_event  [panic site crates/server/shamir-server/src/engine/db_handler/tests/handlers/activity/read_outcome_audit_tests.rs:628]
    - engine::db_handler::tests::misc::p1064_ddl_op_status_acl_tests::rv_db_48da8907_missing_table_status_uses_unknown_table_code  [panic site crates/server/shamir-server/src/engine/db_handler/tests/misc/p1064_ddl_op_status_acl_tests.rs:169]
- CLASS (4 test(s)): panic text begins: status: "invalid_request"
    - engine::db_handler::tests::policy::backup_online::schedule_section_tests::aborting_the_scheduler_task_removes_the_section  [panic site crates/server/shamir-server/src/engine/db_handler/tests/policy/backup_online/schedule_section_tests.rs:429]
    - engine::db_handler::tests::policy::backup_online::schedule_section_tests::scheduler_exit_removes_the_schedule_section  [panic site crates/server/shamir-server/src/engine/db_handler/tests/policy/backup_online/schedule_section_tests.rs:291]
    - engine::db_handler::tests::policy::backup_online::schedule_section_tests::status_read_leaves_the_exported_success_stamp_untouched  [panic site crates/server/shamir-server/src/engine/db_handler/tests/policy/backup_online/schedule_section_tests.rs:599]
    - engine::db_handler::tests::policy::backup_online::schedule_section_tests::two_scheduler_generations_are_independent  [panic site crates/server/shamir-server/src/engine/db_handler/tests/policy/backup_online/schedule_section_tests.rs:358]
- CLASS (3 test(s)): panic text begins: request completed before activation pause: Ok([129, 14, 129, 0, 0])
    - engine::db_handler::tests::handlers::subscribe_handler_tests::activation_revalidates_nested_source_via_request_handler  [panic site crates/server/shamir-server/src/engine/db_handler/tests/handlers/subscribe_handler_tests.rs:495]
    - engine::db_handler::tests::handlers::subscribe_handler_tests::activation_revalidates_cap_skipped_source_via_request_handler  [panic site crates/server/shamir-server/src/engine/db_handler/tests/handlers/subscribe_handler_tests.rs:495]
    - engine::db_handler::tests::handlers::subscribe_handler_tests::activation_revalidates_reserved_source_via_request_handler  [panic site crates/server/shamir-server/src/engine/db_handler/tests/handlers/subscribe_handler_tests.rs:495]
- CLASS (3 test(s)): panic text begins: assertion `left == right` failed: wrong code; message: validation left: "validation" right: "invalid
    - engine::db_handler::tests::policy::schema_migration_follower_tests::follower_refuses_application_schema_plan_as_stale  [panic site crates/server/shamir-server/src/engine/db_handler/tests/policy/schema_migration_follower_tests.rs:142]
    - engine::db_handler::tests::policy::schema_migration_follower_tests::follower_refuses_application_schema_apply_as_stale  [panic site crates/server/shamir-server/src/engine/db_handler/tests/policy/schema_migration_follower_tests.rs:233]
    - engine::db_handler::tests::policy::schema_migration_follower_tests::follower_refuses_application_schema_status_as_stale  [panic site crates/server/shamir-server/src/engine/db_handler/tests/policy/schema_migration_follower_tests.rs:92]
- CLASS (2 test(s)): panic text begins: assertion failed: matches!(wire(&handler, &owner, DbRequest::TxExecute { query_version: CURRENT_QUER
    - engine::db_handler::activity::tests::commit_cleanup_tests::begin_binds_the_repository_it_opened_on  [panic site crates/server/shamir-server/src/engine/db_handler/repo_admin/activity/tests/cancellation/commit_cleanup_tests.rs:665]
    - engine::db_handler::activity::tests::commit_cleanup_tests::drop_before_the_pipeline_releases  [panic site crates/server/shamir-server/src/engine/db_handler/repo_admin/activity/tests/cancellation/commit_cleanup_tests.rs:489]
- CLASS (2 test(s)): panic text begins: assertion failed: matches!(fetch_result, DbResponse::Error { ref fault } if fault.code == shamir_que
    - engine::db_handler::activity::tests::cursor_removal_tests::cross_user_admin_cancel_blocks_nonfinal_page_publication  [panic site crates/server/shamir-server/src/engine/db_handler/repo_admin/activity/tests/cancellation/cursor_removal_tests.rs:519]
    - engine::db_handler::activity::tests::cursor_removal_tests::final_page_fetch_preserves_replacement_cursor  [panic site crates/server/shamir-server/src/engine/db_handler/repo_admin/activity/tests/cancellation/cursor_removal_tests.rs:220]
- CLASS (2 test(s)): panic text begins: write failed: BatchResponse { id: 1, results: {OpSlot(0): QueryResult { receipt: None, records: [Ful
    - engine::db_handler::tests::handlers::repl_handler_tests::pull_returns_read_error_when_head_read_fails  [panic site crates/server/shamir-server/src/engine/db_handler/tests/handlers/repl_handler_tests.rs:197]
    - engine::db_handler::tests::handlers::repl_handler_tests::pull_returns_events_after_writes  [panic site crates/server/shamir-server/src/engine/db_handler/tests/handlers/repl_handler_tests.rs:197]
- CLASS (2 test(s)): panic text begins: assertion `left == right` failed: the fixed refusal code must not change: validation left: "validati
    - engine::db_handler::tests::receipts::export_form_tests::a_when_guard_on_the_export_entry_is_refused  [panic site crates/server/shamir-server/src/engine/db_handler/tests/receipts/export_form_tests.rs:44]
    - engine::db_handler::tests::receipts::export_form_tests::an_after_edge_onto_the_export_entry_is_refused  [panic site crates/server/shamir-server/src/engine/db_handler/tests/receipts/export_form_tests.rs:44]
- CLASS (2 test(s)): panic text begins: the whole request is denied by the fixed refusal, in either alias order
    - engine::db_handler::tests::receipts::subscription_oracles::request_denial_tests::whole_request_denied_when_the_denied_source_follows_the_granted_subscribe  [panic site crates/server/shamir-server/src/engine/db_handler/tests/receipts/subscription_oracles/request_denial_tests.rs:95]
    - engine::db_handler::tests::receipts::subscription_oracles::request_denial_tests::whole_request_denied_when_the_denied_source_precedes_the_granted_subscribe  [panic site crates/server/shamir-server/src/engine/db_handler/tests/receipts/subscription_oracles/request_denial_tests.rs:95]
- CLASS (1 test(s)): panic text begins: assertion failed: matches!(shamir_query_types::wire::codec::wire_decode::<DbResponse>(&result).unwra
    - engine::db_handler::activity::tests::cancellation_tail_tests::tx_execute_with_taken_context_returns_typed_tx_not_found  [panic site crates/server/shamir-server/src/engine/db_handler/repo_admin/activity/tests/cancellation/tail_tests.rs:991]
- CLASS (1 test(s)): panic text begins: a rollback after the removal is refused: Error { fault: WireFault { code: Validation, repo: None, pa
    - engine::db_handler::activity::tests::tx_release_tests::a_repeated_release_is_harmless  [panic site crates/server/shamir-server/src/engine/db_handler/repo_admin/activity/tests/tx_release_tests.rs:614]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed: slot exhausted left: "validation" right: "invalid_request"
    - engine::db_handler::tests::handlers::activity::operator_status_tests::status_takes_the_application_request_slot  [panic site crates/server/shamir-server/src/engine/db_handler/tests/handlers/activity/operator_status_tests.rs:133]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed: both unavailable-table refusals must be indistinguishable left: [(
    - engine::db_handler::tests::handlers::activity::read_outcome_audit_tests::get_record_refusal_emits_one_security_audit_record  [panic site crates/server/shamir-server/src/engine/db_handler/tests/handlers/activity/read_outcome_audit_tests.rs:511]
- CLASS (1 test(s)): panic text begins: assertion failed: matches!(send(&handler, &session, fetch_next(cursor_id, None)).await, DbResponse::
    - engine::db_handler::tests::handlers::activity::read_outcome_audit_tests::refused_fetch_after_table_acl_revocation_audits_original_scope  [panic site crates/server/shamir-server/src/engine/db_handler/tests/handlers/activity/read_outcome_audit_tests.rs:717]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed: first subscription should get sub_id = 1 left: 0 right: 1
    - engine::db_handler::tests::handlers::subscribe_handler_tests::activate_subscriptions_injects_sub_id_into_response  [panic site crates/server/shamir-server/src/engine/db_handler/tests/handlers/subscribe_handler_tests.rs:174]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed: two subscriptions granted left: 3 right: 2
    - engine::db_handler::tests::handlers::subscribe_handler_tests::activate_subscriptions_enforces_per_connection_cap  [panic site crates/server/shamir-server/src/engine/db_handler/tests/handlers/subscribe_handler_tests.rs:300]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed: safe fold "tx_not_found" drifted left: Validation right: InvalidRe
    - engine::db_handler::tests::misc::invalid_request_tests::fault_code_maps_evidenced_labels_to_intended_codes  [panic site crates/server/shamir-server/src/engine/db_handler/tests/misc/invalid_request_tests.rs:516]
- CLASS (1 test(s)): panic text begins: assertion failed: matches!(send(&handler, &owner, legacy).await, DbResponse::Error { ref fault } if 
    - engine::db_handler::tests::handlers::visibility_handler_tests::visibility_wire_authorization_overrides_and_legacy_gate  [panic site crates/server/shamir-server/src/engine/db_handler/tests/handlers/visibility_handler_tests.rs:85]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed: label "unknown_field_id" lost its code left: InvalidRequest right:
    - engine::db_handler::tests::misc::invalid_request_tests::fault_code_round_trips_every_primary_label  [panic site crates/server/shamir-server/src/engine/db_handler/tests/misc/invalid_request_tests.rs:473]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed: unclassified "query" drifted off the safe fold left: Validation ri
    - engine::db_handler::tests::misc::invalid_request_tests::fault_code_unclassified_labels_stay_invalid_request  [panic site crates/server/shamir-server/src/engine/db_handler/tests/misc/invalid_request_tests.rs:610]
- CLASS (1 test(s)): panic text begins: assertion failed: matches!(&response, DbResponse::Error { ref fault } if crate::db_handler::db_fault
    - engine::db_handler::tests::misc::invalid_request_tests::handler_rejects_unknown_batch_key_as_invalid_request  [panic site crates/server/shamir-server/src/engine/db_handler/tests/misc/invalid_request_tests.rs:249]
- CLASS (1 test(s)): panic text begins: serde detail must name offending numeric field id, got "MessagePack decoding failed: invalid type: b
    - engine::db_handler::tests::misc::invalid_request_tests::unknown_batch_key_fails_decode_and_names_the_field  [panic site crates/server/shamir-server/src/engine/db_handler/tests/misc/invalid_request_tests.rs:195]
- CLASS (1 test(s)): panic text begins: called `Result::unwrap()` on an `Err` value: Dictionary(UnknownField("id"))
    - engine::db_handler::tests::misc::node_mode_tests::readwrite_allows_write_batch  [panic site crates/server/shamir-server/src/engine/db_handler/tests/misc/node_mode_tests.rs:158]
- CLASS (1 test(s)): panic text begins: encode response: Syntax("DVal requires numeric wire encoding")
    - engine::db_handler::tests::misc::record_id_wire_roundtrip_tests::rv_query_types_a984dfed_poll_by_response_string_through_handler  [panic site crates/server/shamir-server/src/engine/db_handler/tests/misc/record_id_wire_roundtrip_tests.rs:99]
- CLASS (1 test(s)): panic text begins: expected one direct record, got: Some(Result(Array([String(""), Bool(false)]), None))
    - engine::db_handler::tests::policy::backup_online::online_backup_dispatch_tests::backup_status_round_trips_to_registry_boundary  [panic site crates/server/shamir-server/src/engine/db_handler/tests/policy/backup_online/online_backup_dispatch_tests.rs:139]
- CLASS (1 test(s)): panic text begins: expected one direct record, got: Some(Result(Array([Bool(false)]), None))
    - engine::db_handler::tests::policy::backup_online::online_backup_dispatch_tests::cancel_backup_round_trips_to_registry_boundary  [panic site crates/server/shamir-server/src/engine/db_handler/tests/policy/backup_online/online_backup_dispatch_tests.rs:139]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed: message: validation left: "validation" right: "invalid_request"
    - engine::db_handler::tests::policy::backup_online::online_backup_dispatch_tests::follower_allows_status_but_refuses_start_and_cancel  [panic site crates/server/shamir-server/src/engine/db_handler/tests/policy/backup_online/online_backup_dispatch_tests.rs:305]
- CLASS (1 test(s)): panic text begins: expected one direct record, got: Some(Result(Array([String("ob-1"), String("<path>")]), None
    - engine::db_handler::tests::policy::backup_online::online_backup_dispatch_tests::start_backup_round_trips_to_registry_boundary  [panic site crates/server/shamir-server/src/engine/db_handler/tests/policy/backup_online/online_backup_dispatch_tests.rs:139]
- CLASS (1 test(s)): panic text begins: test thread: Any { .. }
    - engine::db_handler::tests::policy::backup_online::restore::restore_tests::restored_online_copy_matches_source_at_seal_on_fresh_target  [panic site crates/server/shamir-server/src/engine/db_handler/tests/policy/backup_online/restore/restore_tests.rs:257]
- CLASS (1 test(s)): panic text begins: status after scheduled run: "invalid_request"
    - engine::db_handler::tests::policy::backup_online::schedule_section_tests::failed_scheduled_run_publishes_stable_last_run_and_survives_a_manual_run  [panic site crates/server/shamir-server/src/engine/db_handler/tests/policy/backup_online/schedule_section_tests.rs:522]
- CLASS (1 test(s)): panic text begins: superuser status: "invalid_request"
    - engine::db_handler::tests::policy::backup_online::schedule_section_tests::superuser_reply_through_real_adapter_lists_schedule_keys  [panic site crates/server/shamir-server/src/engine/db_handler/tests/policy/backup_online/schedule_section_tests.rs:202]
- CLASS (1 test(s)): panic text begins: assertion failed: matches!(send(&handler, &session, legacy).await, DbResponse::Error { ref fault } i
    - engine::db_handler::tests::policy::commit_visibility_policy_tests::invalid_commit_policy_consumes_owned_handle_but_version_and_owner_gates_do_not  [panic site crates/server/shamir-server/src/engine/db_handler/tests/policy/commit_visibility_policy_tests.rs:409]
- CLASS (1 test(s)): panic text begins: Error { fault: WireFault { code: VisibilityWaitInvalid, repo: None, path: None, op_trace: None, row_
    - engine::db_handler::tests::policy::commit_visibility_policy_tests::execute_validates_all_overrides_before_writes_and_default_strict_is_not_forbidden  [panic site crates/server/shamir-server/src/engine/db_handler/tests/policy/commit_visibility_policy_tests.rs:164]
- CLASS (1 test(s)): panic text begins: assertion failed: matches!(send(&handler, &session, commit(handle, Some(STATUS))).await, DbResponse:
    - engine::db_handler::tests::policy::commit_visibility_policy_tests::pending_commit_consumes_handle_releases_snapshot_and_reconciles_over_wire  [panic site crates/server/shamir-server/src/engine/db_handler/tests/policy/commit_visibility_policy_tests.rs:216]
- CLASS (1 test(s)): panic text begins: called `Result::unwrap()` on an `Err` value: Syntax("nested for_each batch must not re-declare scope
    - engine::db_handler::tests::policy::commit_visibility_policy_tests::recursive_body_invalid_overrides_fail_closed_before_writes  [panic site crates/server/shamir-server/src/engine/db_handler/tests/policy/commit_visibility_policy_tests.rs:69]
- CLASS (1 test(s)): panic text begins: called `Result::unwrap()` on an `Err` value: Syntax("nested sub-batch must not re-declare scopes (§B
    - engine::db_handler::tests::policy::commit_visibility_policy_tests::tx_execute_still_rejects_commit_only_options_without_consuming_handle  [panic site crates/server/shamir-server/src/engine/db_handler/tests/policy/commit_visibility_policy_tests.rs:69]
- CLASS (1 test(s)): panic text begins: expected batch
    - engine::db_handler::tests::receipts::handler_tests::bounded_startup_default_applies_and_pending_reservation_shrinks_then_releases  [panic site crates/server/shamir-server/src/engine/db_handler/tests/receipts/handler_tests.rs:95]
- CLASS (1 test(s)): panic text begins: assertion failed: matches!(response, DbResponse::Batch { .. })
    - engine::db_handler::tests::receipts::subscription_ack_tests::default_selector_numeric_request_emits_typed_grant_bytes  [panic site crates/server/shamir-server/src/engine/db_handler/tests/receipts/subscription_ack_tests.rs:244]
- CLASS (1 test(s)): panic text begins: mixed write + unsubscribe batch must succeed
    - engine::db_handler::tests::receipts::subscription_ack_tests::mixed_write_and_unsubscribe_keeps_the_independent_write_outcome  [panic site crates/server/shamir-server/src/engine/db_handler/tests/receipts/subscription_ack_tests.rs:332]
- CLASS (1 test(s)): panic text begins: subscribe grants
    - engine::db_handler::tests::receipts::subscription_ack_tests::numeric_cohort_request_emits_the_projected_reply_and_keeps_the_slot  [panic site crates/server/shamir-server/src/engine/db_handler/tests/receipts/subscription_ack_tests.rs:181]
- CLASS (1 test(s)): panic text begins: matching write: QueryError { alias: "0", message: "repo scope is not present in the request scope ta
    - engine::db_handler::tests::receipts::subscription_oracles::ack_limit_tests::ack_at_the_exact_measured_limit_is_accepted_gate_released_slot_stays  [panic site crates/server/shamir-server/src/engine/db_handler/tests/receipts/subscription_oracles/ack_limit_tests.rs:202]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed: the projected reply must equal the shared DbResponse::Batch encode
    - engine::db_handler::tests::receipts::subscription_oracles::grant_reply_oracle_tests::projected_reply_without_grants_equals_the_db_response_batch_encode  [panic site crates/server/shamir-server/src/engine/db_handler/tests/receipts/subscription_oracles/grant_reply_oracle_tests.rs:180]
- CLASS (1 test(s)): panic text begins: the ordinary alias is present: Unsupported
    - engine::db_handler::tests::receipts::subscription_oracles::grant_reply_oracle_tests::projected_reply_decodes_to_its_full_extent_with_checked_slots  [panic site crates/server/shamir-server/src/engine/db_handler/tests/receipts/subscription_oracles/grant_reply_oracle_tests.rs:275]
- CLASS (1 test(s)): panic text begins: marker field interned
    - engine::db_handler::tests::receipts::subscription_oracles::marker_tests::nested_sub_batch_subscribe_is_a_marker_never_a_live_handle  [panic site crates/server/shamir-server/src/engine/db_handler/tests/receipts/subscription_oracles/marker_tests.rs:78]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed left: 1 right: 2
    - engine::db_handler::tests::repo_audit::tests::foreach_execution_audits_each_alter_iteration  [panic site crates/server/shamir-server/src/engine/db_handler/tests/receipts/repo_audit/tests.rs:229]
- CLASS (1 test(s)): panic text begins: assertion failed: matches!(response, DbResponse::Batch { response } if response.results.is_empty())
    - engine::db_handler::tests::repo_audit::tests::observer_audits_effective_policy_even_when_result_is_suppressed  [panic site crates/server/shamir-server/src/engine/db_handler/tests/receipts/repo_audit/tests.rs:113]
FAILING TESTS WITHOUT A CAPTURED PANIC LINE (31; usually a consequence of another test, a timeout or a runtime-job panic; find the cause from the source):
    - engine::db_handler::tests::handlers::activity::activity_privacy_tests::activity_privacy_no_literals_or_credentials
    - engine::db_handler::tests::handlers::activity::activity_privacy_tests::budget_parked_target_keeps_cancelled_error_at_tiny_result_cap
    - engine::db_handler::tests::handlers::activity::activity_request_slot_tests::real_write_is_refused_before_side_effect_when_session_is_saturated
    - engine::db_handler::tests::handlers::activity::shape_stats_tests::cancelled_reset_does_not_wipe
    - engine::db_handler::tests::handlers::activity::shape_stats_tests::permission_denial_shapes
    - engine::db_handler::tests::handlers::activity::shape_stats_tests::shape_stats_limits_order_and_typed_refusals
    - engine::db_handler::tests::misc::node_mode_tests::rv_server_c73466a7_readonly_tx_commit_with_staged_writes_rejected
    - engine::db_handler::tests::misc::p1064_ddl_op_status_acl_tests::invalid_op_id_refusal_is_identical_for_closed_and_absent_tables
    - engine::db_handler::tests::misc::tx_execute_lifecycle_tests::ordinary_query_error_preserves_handle_for_successful_execute
    - engine::db_handler::tests::misc::tx_execute_lifecycle_tests::tx_execute_explicit_wrong_existing_repo_consumes_handle
    - engine::db_handler::tests::misc::tx_execute_lifecycle_tests::tx_execute_explicit_wrong_missing_repo_consumes_handle
    - engine::db_handler::tests::misc::tx_execute_lifecycle_tests::tx_execute_invalid_pagination_masks_absent_and_closed_and_preserves_handle
    - engine::db_handler::tests::misc::tx_execute_lifecycle_tests::tx_execute_quarantine_masks_absent_and_closed_table_equally
    - engine::db_handler::tests::misc::tx_execute_lifecycle_tests::tx_execute_refuses_replacement_repo_and_unchanged_repo_control_works
    - engine::db_handler::tests::misc::tx_execute_lifecycle_tests::tx_execute_refuses_when_bound_repository_name_no_longer_resolves
    - engine::db_handler::tests::misc::tx_execute_lifecycle_tests::tx_execute_wrong_repo_refusal_preserves_unrelated_transaction
    - engine::db_handler::tests::misc::tx_execute_lifecycle_tests::vis1_legacy_requests_reject_before_writes_and_commit_consumption
    - engine::db_handler::tests::misc::tx_execute_lifecycle_tests::zero_lifetime_rejects_execute_removes_handle_and_frees_session
    - engine::db_handler::tests::policy::activity_follower_view_tests::follower_allows_unsigned_cancel_request
    - engine::db_handler::tests::policy::batch_tree_policy_tests::non_superuser_data_only_sub_batch_executes_write
    - engine::db_handler::tests::policy::batch_tree_policy_tests::non_superuser_nested_admin_rejected_at_one_and_three_levels
    - engine::db_handler::tests::policy::batch_tree_policy_tests::readonly_nested_write_reports_leaf_alias
    - engine::db_handler::tests::policy::batch_tree_policy_tests::rv_query_types_a3d93402_foreach_template_hmac_checked_before_iteration
    - engine::db_handler::tests::policy::batch_tree_policy_tests::superuser_nested_drop_requires_correct_hmac_and_executes
    - engine::db_handler::tests::policy::batch_tree_policy_tests::tx_execute_rejects_nested_admin_before_execution
    - engine::db_handler::tests::policy::limits::server_limit_policy_tests::server_policy_rejects_aggregate_work_in_execute_and_tx_execute
    - engine::db_handler::tests::policy::limits::server_limit_policy_tests::server_policy_rejects_iterations_in_execute_and_tx_execute
    - engine::db_handler::tests::policy::limits::server_limit_policy_tests::server_policy_rejects_nesting_in_execute_and_tx_execute
    - engine::db_handler::tests::policy::limits::server_limit_policy_tests::server_policy_rejects_pagination_in_execute_and_tx_execute
    - engine::db_handler::tests::policy::limits::server_limit_policy_tests::server_policy_rejects_total_queries_in_execute_and_tx_execute
    - engine::db_handler::tests::receipts::subscription_oracles::marker_tests::tx_batch_subscribe_is_a_marker_never_a_live_handle
WRITE SET: crates/server/shamir-server/src/engine/db_handler/tests/{policy,receipts,misc,handlers,repo_audit}/**, crates/server/shamir-server/src/engine/db_handler/activity tests and, only when a production defect is proven, the production files they exercise under crates/server/shamir-server/src/engine/db_handler/. Siblings: srvdbh1 owns db_handler/tests/{cursor,budget}, srvlib3 owns the rest of shamir-server src.
MUST STAY GREEN: clippy -D warnings --all-targets on every crate you touch (the orchestrator runs it): no unused imports, no dead code after you delete or replace a helper; every file under 1000 lines; every touched folder at most 7 direct entries.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane `cargo` itself is blocked; the ONLY compile access is the command `lanegate <crate> [<crate> ...]` (fmt + clippy -D warnings --all-targets + layout for the crates you touched, serialized through the machine-wide queue; it may wait in the queue and run 10-40 minutes: run it in the foreground and wait for it, do not start cargo any other way). When your edits are complete run `lanegate` once, fix EVERY error it prints, run it again until it prints fmt_rc=0, clippy_rc=0 and layout_rc=0 (a failing layout check on a folder you did not touch is pre-existing: say so), and only then write the final report. Never run any test, build, tsc or vitest. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
