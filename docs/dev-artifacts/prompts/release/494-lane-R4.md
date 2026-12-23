NUMERIC CUTOVER - TEST FIXTURE MIGRATION (tasks #2280, #2031; owner decisions 2026-12-14: only the compact numeric wire exists, the named wire is deleted, SDK consumers never see numbers: the public APIs keep names and builders and the SDK maps names to numbers).

Context. Your base `numeric-cutover-int-2210` is master + the production cutover lanes: the Rust client defaults to the numeric codec (B1), the server entrances (native session, REST, token WS) accept ONLY numeric DbRequest bodies and reply numeric (B3), the shell/addon dial numeric (B6), the TS clients drop bodyCodec (B2). CI ran the tests on that tree: hundreds of tests that still SEND a named request or DECODE a reply with named serde now fail. The dominant failure texts are `decode response: Syntax("missing field `kind`")`, `missing field `op``, `invalid type: map, expected a string` and `numeric request required`: the test code speaks the retired named grammar. These are stale TEST fixtures, not production bugs; fix them.

How to work. (1) Find the SHARED helper(s) first: most failing tests go through a handful of common test helpers (a named request encoder, a named reply decoder, a fake server/frame builder). Fix the helper once to speak the numeric grammar through the production numeric writer/reader of the same crate (shamir-query-types wire preflight/codec: the numeric request lowering and `decode_db_response`-style strict readers; copy the idiom of an existing green numeric test such as the numeric dial tests), then check each remaining failing test individually. (2) A test whose SUBJECT is the retired named behaviour (named reply accepted, codec negotiation, named-vs-numeric comparison, 'legacy grant', 'mixed codec on one connection') is deleted, or turned into the strict refusal check when the refusal is observable on the current tree; say which in the report. Never weaken an assertion to make it pass, never add `#[ignore]`, never widen a bound. (3) Build every expected byte from the real encoders. (4) Do not edit production code unless a test proves a real defect: then make the narrowest fix and flag it loudly in the report. (5) Do not touch files outside your scope; list needed changes there instead.

Rules (binding): no builds, no tests, no cargo run, no npm; allowed locally only reading, `rustfmt --edition 2021` on changed `.rs` files and `python -I scripts/ci/check_layout.py` (at most 7 entries per folder, at most 1000 lines per file; new helper code goes into a new small file in the same test folder wired through the folder's manifest `mod.rs`; no inline `#[cfg(test)]` modules; imports at the top; no new `#[allow]`). Read every changed line as the compiler would (imports, privacy, moves, unused items under -D warnings, test-name clashes). No git mutation (no reset/checkout/clean/stash/restore/rm); never delete or move files (a deleted test = overwrite the file with its remaining content; if the whole file must go, empty it down to nothing useful only if its manifest line can be removed in the same change, otherwise report it).

Report (at most twelve lines): the shared helpers you fixed, how many failing tests each fix covered, tests deleted and why, rustfmt/layout exit codes, crates to gate, and what you could not verify.

YOUR SCOPE AND THE FAILING TESTS (from the CI log of the candidate; names are `crate  test-path`):
SCOPE R4: integration tests `crates/engine/shamir-db/tests` (schema_ddl and others) and `crates/server/shamir-server/tests` (e2e, admin; excluding `tests/repl` already fixed by another lane). NOT shamir-e2e.

shamir-db::schema_ddl  create_index_validation_e2e::server_rejects_empty_fields
shamir-db::schema_ddl  create_index_validation_e2e::server_accepts_valid_vector_index
shamir-db::schema_ddl  create_index_validation_e2e::server_rejects_include_on_non_btree
shamir-db::schema_ddl  create_index_validation_e2e::server_rejects_include_without_sorted
shamir-db::schema_ddl  create_index_validation_e2e::server_rejects_unique_vector_index
shamir-db::schema_ddl  create_index_validation_e2e::server_rejects_unknown_vector_metric
shamir-db::schema_ddl  create_index_validation_e2e::server_rejects_sorted_fts_index
shamir-db::schema_ddl  create_index_validation_e2e::server_rejects_vector_missing_dim
shamir-server::admin  activity::activity_view_under_load::activity_view_under_load
shamir-server::admin  activity::cancel_commit_test::cancel_tx_vs_commit_race
shamir-server::admin  activity::cancel_commit_test::cancel_tx_refuses_parked_committing
shamir-server::admin  activity::cancel_commit_test::cancel_wakes_as_of_visibility_wait
shamir-server::admin  activity::cancel_lock_tests::cancel_cursor_admin_own_session_cursor_is_allowed
shamir-server::admin  activity::cancel_lock_tests::cancel_cursor_admin_releases_pinned_snapshot
shamir-server::admin  activity::cancel_lock_tests::cancel_interactive_tx_rolls_back
shamir-server::admin  activity::cancel_commit_test::durable_phase_commit_refusal
shamir-server::admin  activity::cancel_lock_tests::cancel_tx_refused_while_request_in_flight
shamir-server::admin  activity::cancel_lock_tests::cancel_releases_all_under_concurrency
shamir-server::admin  activity::cancel_lock_tests::cancel_tx_holding_record_locks_unblocks_waiter
shamir-server::admin  activity::cancel_lock_tests::cancel_tx_never_removes_replacement_under_stale_authorization
shamir-server::admin  activity::cancel_lock_tests::cancel_wakes_parked_lock_wait
shamir-server::admin  activity::cancel_lock_tests::cancelled_code_on_error_path
shamir-server::admin  activity::cancel_lock_tests::permission_denial_activity_cancel_half
shamir-server::admin  activity::permission_denial_activity::permission_denial_activity
shamir-server::admin  backup_restore_e2e::backup_roundtrip::backup_then_restore_recovers_data
shamir-server::admin  backup_restore_e2e::restore_cli::restore_cli_rolls_back_data_and_invalidates_tickets
shamir-server::admin  backup_restore_e2e::restore_failure::restore_failure_at_pre_swap_invalidation_leaves_data_dir_untouched
shamir-server::admin  backup_restore_e2e::unclean_restore::backup_unclean_server_restore_certifies_before_serving_pull
shamir-server::admin  change_password_e2e::change_password_success_persists_revokes_and_kills_other_sessions
shamir-server::admin  change_password_e2e::change_password_wrong_old_proof_rejected_and_changes_nothing
shamir-server::admin  permission_e2e::coarse_gate::coarse_gate_access_tree_and_list_semantics
shamir-server::admin  permission_e2e::coarse_gate::coarse_gate_describe_and_get_schema_follow_own_table_authz
shamir-server::admin  permission_e2e::coarse_gate::coarse_gate_non_exempted_ops_stay_superuser_only
shamir-server::admin  permission_e2e::modes::permission_deny_allow_by_mode
shamir-server::admin  permission_e2e::modes::permission_group_grant
shamir-server::admin  permission_e2e::modes::permission_open_default_allows_any_user
shamir-server::admin  permission_e2e::nested_batch::nested_batch_read_of_forbidden_table_stays_denied
shamir-server::admin  shell::commands::state::state_projection_tests::typed_id8_and_named_replies_render_identical_subscription_output
shamir-server::admin  shell_tests::access_activity_parked_cancel::parked_request_is_cancelled_through_the_shell
shamir-server::admin  shell_tests::maintenance_migrations::schema_migration_status_reports_an_applied_migration
shamir-server::admin  shell_tests::maintenance_versions::identity_mismatch_is_not_an_empty_journal
shamir-server::admin  shell_tests::refusals::shell_token_commands_outside_subset_never_dial
shamir-server::admin  shell_tests::secure_transports::listeners::shell_secure_https_and_token_wss_catalogue
shamir-server::admin  shell_tests::secure_transports::listeners::shell_token_db_list_requires_unscoped_token_with_root_list
shamir-server::admin  shell_tests::secure_transports::misclassified::shell_token_wss_rest_only_token_channel_denied
shamir-server::admin  shell_tests::secure_transports::profile_probes::shell_token_env_var_used_by_token_transport_only
shamir-server::admin  shell_tests::secure_transports::server_perimeter::server_refuses_describe_repo_on_token_transports
shamir-server::admin  shell_tests::state_data_token_subset::token_data_head_credential_reflection_fails_closed
shamir-server::admin  shell_tests::state_data_token_subset::token_database_read_table_unavailable
shamir-server::admin  shell_tests::state_data_token_subset::token_subset_zero_dial_proven_by_relay_counter
shamir-server::admin  user_admin_port_wire::create_user_routes_through_port_to_real_directory
shamir-server::admin  user_admin_port_wire::create_user_with_reserved_superuser_role_leaves_no_orphan_account
shamir-server::admin  user_admin_port_wire::create_user_with_roles_changed_hmac_rejected_and_user_not_created
shamir-server::admin  user_admin_port_wire::drop_user_routes_through_port_and_removes_from_directory
shamir-server::admin  user_admin_port_wire::grant_role_routes_through_port_to_real_directory
shamir-server::admin  user_admin_port_wire::list_users_reflects_resolver_data
shamir-server::admin  user_admin_port_wire::list_users_without_resolver_returns_not_supported
shamir-server::admin  user_admin_port_wire::revoke_role_routes_through_port_to_real_directory
shamir-server::admin  user_admin_port_wire::scoped_user_has_database_field_in_directory
shamir-server::e2e  http_login::login_policy::disabled_http_login_hides_both_routes
shamir-server::e2e  http_login::login_flow::http_login_success_and_rejections
shamir-server::e2e  http_rest::audit::http_rest_shutdown_closes_accepted_keep_alive_connection_and_restarts
shamir-server::e2e  http_rest::lifecycle::http_rest_allowed_owner_read_and_shutdown_restart_preserve_data
shamir-server::e2e  http_rest::lifecycle::http_rest_tls_listener_serves_authenticated_ping
shamir-server::e2e  http_rest::policy::http_rest_failure_flood_is_rate_limited_with_retry_after
shamir-server::e2e  http_rest::policy::http_rest_scope_denial_and_read_only_write_return_forbidden
shamir-server::e2e  http_rest::rails::http_rest_remote_plaintext_opt_in_allows_executor_after_write_rail
shamir-server::e2e  http_ws::native::http_ws_native_group
shamir-server::e2e  http_ws::revocation::http_ws_revocation_expiry_group
shamir-server::e2e  interactive_tx_e2e::interactive_tx_foreign_session_rejected_wire
shamir-server::e2e  http_ws::shutdown::http_ws_shutdown_group
shamir-server::e2e  interactive_tx_e2e::interactive_tx_happy_path_wire
shamir-server::e2e  interactive_tx_e2e::interactive_tx_rollback_discards_writes
shamir-server::e2e  ipc_e2e::ipc_accept_loop_scram_batch
shamir-server::e2e  mvp_e2e::mvp_full_pipeline_tls_scram_batch_query
shamir-server::e2e  mvp_ws_e2e::mvp_full_pipeline_ws_native_tls_scram_batch_query
shamir-server::e2e  persistence_e2e::data_written_via_wire_survives_restart
shamir-server::e2e  plain_tcp_e2e::plain_tcp_accept_loop_scram_batch
shamir-server::e2e  subscriptions_e2e::acl::crit5_acl_authorized_table_still_delivers
shamir-server::e2e  subscriptions_e2e::acl::crit5_acl_denied_table_delivers_nothing
shamir-server::e2e  subscriptions_e2e::acl::crit5_mixed_subscription_with_a_denied_source_is_refused_whole
shamir-server::e2e  subscriptions_e2e::acl::crit5_preflight_refusal_precedes_batch_writes_and_is_indistinguishable
shamir-server::e2e  subscriptions_e2e::basics::basic_subscribe_yields_event_on_insert
shamir-server::e2e  subscriptions_e2e::basics::filter_drops_unmatched_events
shamir-server::e2e  subscriptions_e2e::basics::multi_repo_subscribe_rejected
shamir-server::e2e  subscriptions_e2e::macro_filter::subscribe_via_macro
shamir-server::e2e  subscriptions_e2e::macro_filter::value_filter_on_put_is_respected
shamir-server::e2e  subscriptions_e2e::routing::unsubscribe_stops_push
shamir-server::e2e  subscriptions_e2e::routing::two_subscriptions_in_one_batch
shamir-server::e2e  token_matrix::gaps::invalidation::ordinary_user_password_change_revokes_http_ws_tokens
shamir-server::e2e  token_matrix::gaps::invalidation::ordinary_user_password_change_revokes_https_wss_tokens
shamir-server::e2e  token_matrix::gaps::issuance_wire::create_token_wire_reveals_secret_once_and_wire_list_omits_it
shamir-server::misc  create_function_gating::create_function_plain_no_hmac_required_a3d93402
shamir-server::e2e  token_matrix::gaps::issuance_wire::for_user_requires_hmac_and_signed_control_uses_same_raw_scram_fixture
shamir-server::misc  create_function_gating::create_function_secret_grants_with_correct_hmac_succeeds_a3d93402
shamir-server::e2e  token_matrix::gaps::privilege::elevated_owner_tokens_cannot_call_privileged_requests_or_batches
shamir-server::misc  create_function_gating::create_function_secret_grants_without_hmac_rejected_a3d93402
shamir-server::e2e  token_matrix::gaps::privilege::metadata_scope_rules_are_observed_over_sockets
shamir-server::misc  create_function_gating::create_function_security_definer_with_correct_hmac_succeeds_a3d93402
shamir-server::e2e  token_matrix::gaps::revoke_race::rest_and_websocket_revoke_race_is_deterministic
shamir-server::misc  create_function_gating::create_function_security_definer_with_wrong_hmac_rejected_a3d93402
shamir-server::e2e  token_matrix::suite::channel_matrix::http_and_https_channel_missing_header_and_query_token_are_unauthorized
shamir-server::misc  create_function_gating::create_function_security_definer_without_hmac_rejected_a3d93402
shamir-server::misc  create_function_gating::create_function_visibility_public_no_hmac_succeeds_a3d93402
shamir-server::e2e  token_matrix::suite::channel_matrix::https_channel_data_and_scope_matrix
shamir-server::misc  db_handler::acl_tx::shomer_dac_denies_non_owner_through_handler_wire
shamir-server::misc  db_handler::acl_tx::tx_too_large_aborts_and_removes_handle
shamir-server::misc  db_handler::acl_tx::tx_under_cap_passes_through
shamir-server::misc  db_handler::gating::admin_batch_allowed_for_superuser
shamir-server::e2e  token_matrix::suite::channel_matrix::wss_channel_data_scope_and_auth_matrix
shamir-server::misc  db_handler::gating::admin_batch_denied_for_non_superuser
shamir-server::misc  db_handler::gating::current_query_version_accepted
shamir-server::misc  db_handler::gating::server_query_limits_cap_clamps_max_queries
shamir-server::misc  db_handler::gating::unsupported_query_version_rejected_before_db_work
shamir-server::misc  db_handler::protocol::batch_response_echoes_request_id
shamir-server::misc  db_handler::protocol::invalid_msgpack_returns_protocol_err
shamir-server::misc  db_handler::protocol::ping_returns_pong
shamir-server::misc  db_handler::protocol::unknown_db_returns_typed_error
shamir-server::misc  db_handler::reads::multi_query_batch_with_query_reference
shamir-server::misc  db_handler::reads::read_with_filter_order_limit_returns_full_payload
shamir-server::misc  db_handler::scram::create_scram_user_denied_for_non_superuser
shamir-server::misc  db_handler::scram::create_scram_user_denied_without_admin_glue
shamir-server::misc  db_handler::scram::create_scram_user_success_then_duplicate
shamir-server::misc  db_handler::scram::create_scram_user_with_reserved_superuser_role_leaves_no_orphan_account
shamir-server::misc  hmac_gate::acl::chgrp_with_correct_hmac_accepted
shamir-server::misc  hmac_gate::acl::chgrp_with_wrong_hmac_rejected
shamir-server::misc  hmac_gate::acl::chgrp_without_hmac_rejected
shamir-server::misc  hmac_gate::acl::chmod_with_correct_hmac_accepted
shamir-server::misc  hmac_gate::acl::chmod_with_wrong_hmac_rejected
shamir-server::misc  hmac_gate::acl::chmod_without_hmac_rejected
shamir-server::misc  hmac_gate::acl::chown_with_correct_hmac_accepted
shamir-server::misc  hmac_gate::acl::chown_with_wrong_hmac_rejected
shamir-server::misc  hmac_gate::acl::chown_without_hmac_rejected
shamir-server::misc  hmac_gate::acl::grant_role_with_wrong_hmac_rejected
shamir-server::misc  hmac_gate::acl::grant_role_without_hmac_rejected
shamir-server::misc  hmac_gate::acl::revoke_role_with_wrong_hmac_rejected
shamir-server::misc  hmac_gate::acl::revoke_role_without_hmac_rejected
shamir-server::misc  hmac_gate::drop_ops::create_function_replace_with_wrong_hmac_rejected_a3d93402
shamir-server::misc  hmac_gate::drop_ops::create_function_replace_without_hmac_rejected_a3d93402
shamir-server::misc  hmac_gate::drop_ops::create_validator_replace_with_wrong_hmac_rejected_a3d93402
shamir-server::misc  hmac_gate::drop_ops::create_validator_replace_without_hmac_rejected_a3d93402
shamir-server::misc  hmac_gate::drop_ops::drop_db_cascade_hmac_binding_rv_query_types_9cde03ef
shamir-server::misc  hmac_gate::drop_ops::drop_db_rejects_v1_tag_boundary_rv_query_types_f1dc8e9a
shamir-server::misc  hmac_gate::drop_ops::drop_db_with_correct_hmac_accepted_a3d93402
shamir-server::misc  hmac_gate::drop_ops::drop_db_without_hmac_rejected_a3d93402
shamir-server::misc  hmac_gate::drop_ops::drop_function_with_valid_hmac_if_exists_is_noop_a3d93402
shamir-server::misc  hmac_gate::drop_ops::drop_function_with_wrong_hmac_rejected_a3d93402
shamir-server::misc  hmac_gate::drop_ops::drop_function_without_hmac_rejected_a3d93402
shamir-server::misc  hmac_gate::drop_ops::drop_index_with_correct_hmac_accepted_a3d93402
shamir-server::misc  hmac_gate::drop_ops::drop_index_without_hmac_rejected_a3d93402
shamir-server::misc  hmac_gate::drop_ops::drop_replication_catalogue_ops_hmac_gate_a3d93402
shamir-server::misc  hmac_gate::drop_ops::drop_table_tag_bound_to_target_table_a3d93402
shamir-server::misc  hmac_gate::drop_ops::drop_table_with_correct_hmac_accepted_a3d93402
shamir-server::misc  hmac_gate::drop_ops::drop_table_with_wrong_hmac_rejected_a3d93402
shamir-server::misc  hmac_gate::drop_ops::drop_table_without_hmac_rejected_a3d93402
shamir-server::misc  hmac_gate::drop_ops::drop_user_requires_hmac_a3d93402
shamir-server::misc  hmac_gate::drop_ops::drop_validator_with_valid_hmac_if_exists_is_noop_a3d93402
shamir-server::misc  hmac_gate::drop_ops::drop_validator_with_wrong_hmac_rejected_a3d93402
shamir-server::misc  hmac_gate::drop_ops::drop_validator_without_hmac_rejected_a3d93402
shamir-server::misc  hmac_gate::groups::add_group_member_with_correct_hmac_accepted
shamir-server::misc  hmac_gate::groups::add_group_member_with_wrong_hmac_rejected
shamir-server::e2e  token_matrix::suite::issuance::ordinary_user_issues_lists_and_revokes_own_tokens
shamir-server::misc  hmac_gate::groups::add_group_member_without_hmac_rejected
shamir-server::misc  hmac_gate::groups::create_group_with_correct_hmac_accepted
shamir-server::misc  hmac_gate::groups::create_group_with_wrong_hmac_rejected
shamir-server::misc  hmac_gate::groups::create_group_without_hmac_rejected
shamir-server::misc  hmac_gate::groups::drop_group_with_correct_hmac_accepted
shamir-server::misc  hmac_gate::groups::drop_group_with_wrong_hmac_rejected
shamir-server::e2e  token_matrix::suite::issuance::token_sessions_cannot_manage_tokens_over_rest
shamir-server::misc  hmac_gate::groups::drop_group_without_hmac_rejected
shamir-server::misc  hmac_gate::groups::remove_group_member_with_correct_hmac_accepted
shamir-server::e2e  token_matrix::suite::lifecycle::admin_revoke_invalidates_online_token
shamir-server::misc  hmac_gate::groups::remove_group_member_with_wrong_hmac_rejected
shamir-server::e2e  token_matrix::suite::lifecycle::preauth_declared_body_flood_does_not_consume_authenticated_body_capacity
shamir-server::misc  hmac_gate::groups::remove_group_member_without_hmac_rejected
shamir-server::misc  hmac_gate::groups::rename_group_with_correct_hmac_accepted
shamir-server::misc  hmac_gate::groups::rename_group_with_wrong_hmac_rejected
shamir-server::e2e  token_matrix::suite::lifecycle::restore_invalidates_tokens_and_allows_fresh_issuance
shamir-server::misc  hmac_gate::groups::rename_group_without_hmac_rejected
shamir-server::e2e  token_matrix::suite::observability::token_listener_socket_traces_redact_rest_and_native_ws_credentials
shamir-server::misc  hmac_gate::misc::create_function_replace_with_valid_hmac_executes_a3d93402
shamir-server::misc  hmac_gate::misc::create_scram_user_with_correct_hmac_accepted
shamir-server::misc  hmac_gate::misc::create_scram_user_with_invalid_precis_name_rejected
shamir-server::misc  hmac_gate::misc::create_scram_user_with_wrong_hmac_rejected
shamir-server::misc  hmac_gate::misc::create_scram_user_without_hmac_rejected
shamir-server::misc  hmac_gate::misc::create_table_passes_without_hmac
shamir-server::misc  hmac_gate::misc::create_validator_replace_with_valid_hmac_executes_a3d93402
shamir-server::misc  hmac_gate::misc::mixed_batch_one_drop_missing_hmac_fails_whole_batch
shamir-server::misc  hmac_gate::misc::read_op_passes_without_hmac
shamir-server::misc  hmac_gate::retention::create_user_with_roles_changed_hmac_rejected
shamir-server::misc  hmac_gate::misc::tag_signed_with_other_session_key_rejected
shamir-server::misc  hmac_gate::retention::create_user_with_wrong_hmac_rejected
shamir-server::misc  hmac_gate::retention::create_user_without_hmac_rejected
shamir-server::misc  hmac_gate::retention::purge_history_with_wrong_hmac_rejected
shamir-server::misc  hmac_gate::retention::purge_history_with_correct_hmac_accepted
shamir-server::misc  hmac_gate::retention::set_retention_with_wrong_hmac_rejected
shamir-server::misc  hmac_gate::retention::purge_history_without_hmac_rejected
shamir-server::misc  hmac_gate::retention::set_retention_with_correct_hmac_accepted
shamir-server::misc  hmac_gate::retention::set_retention_without_hmac_rejected
shamir-server::misc  reference_compat::reference_dir_opens_semantically
shamir-server::misc  slow_query_log::warn_line_emitted_when_query_exceeds_threshold
shamir-server::repl  repl_convergence_e2e::repl_convergence_s3_readonly_gate_rejects_client_writes_but_allows_replication
shamir-server::repl  repl_pull_e2e::repl_deny_by_default_no_replicator_role
shamir-server::repl  repl_pull_e2e::repl_hello_and_pull_with_events
shamir-server::repl  repl_pull_e2e::repl_long_poll_empty_tail_does_not_hang
shamir-server::repl  set_replicator_wire::set_replicator_missing_hmac_rejected
shamir-server::repl  set_replicator_wire::set_replicator_non_superuser_session_denied
shamir-server::repl  set_replicator_wire::set_replicator_revoke_after_grant_succeeds
shamir-server::repl  set_replicator_wire::set_replicator_unknown_user_returns_not_found
shamir-server::repl  set_replicator_wire::set_replicator_with_correct_hmac_grants
shamir-server::repl  set_replicator_wire::set_replicator_wrong_hmac_rejected
shamir-server::repl  set_superuser_wire::set_superuser_missing_hmac_rejected
shamir-server::repl  set_superuser_wire::set_superuser_non_superuser_session_denied
shamir-server::repl  set_superuser_wire::set_superuser_revoke_last_refused
shamir-server::repl  set_superuser_wire::set_superuser_revoke_last_uses_invalid_owner_code
shamir-server::repl  set_superuser_wire::set_superuser_unknown_user_returns_not_found
shamir-server::repl  set_superuser_wire::set_superuser_with_correct_hmac_grants
shamir-server::repl  set_superuser_wire::set_superuser_wrong_hmac_rejected

SAMPLE PANICS (crate test, then message):
shamir-db::schema_ddl create_index_validation_e2e::server_rejects_empty_fields
  error should mention 'at least one field': invalid type: integer `0`, expected a string
    stack backtrace:
       0: __rustc::rust_begin_unwind

shamir-db::schema_ddl create_index_validation_e2e::server_accepts_valid_vector_index
  valid vector index must succeed: Some("invalid type: integer `0`, expected a string")
    stack backtrace:
       0: __rustc::rust_begin_unwind

shamir-db::schema_ddl create_index_validation_e2e::server_rejects_include_on_non_btree
  error should mention 'include' and 'fts': invalid type: integer `0`, expected a string
    stack backtrace:
       0: __rustc::rust_begin_unwind

shamir-db::schema_ddl create_index_validation_e2e::server_rejects_include_without_sorted
  error should mention 'include' and 'sorted': invalid type: integer `0`, expected a string
    stack backtrace:
       0: __rustc::rust_begin_unwind

shamir-db::schema_ddl create_index_validation_e2e::server_rejects_unique_vector_index
  error should mention 'unique' and 'vector': invalid type: integer `0`, expected a string
    stack backtrace:
       0: __rustc::rust_begin_unwind

shamir-db::schema_ddl create_index_validation_e2e::server_rejects_unknown_vector_metric
  error should mention the bad metric 'consine': invalid type: integer `0`, expected a string
    stack backtrace:
       0: __rustc::rust_begin_unwind

shamir-db::schema_ddl create_index_validation_e2e::server_rejects_sorted_fts_index
  error should mention 'sorted' and 'fts': invalid type: integer `0`, expected a string
    stack backtrace:
       0: __rustc::rust_begin_unwind

shamir-db::schema_ddl create_index_validation_e2e::server_rejects_vector_missing_dim
  error should mention 'vector_dim': invalid type: integer `0`, expected a string
    stack backtrace:
       0: __rustc::rust_begin_unwind

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
