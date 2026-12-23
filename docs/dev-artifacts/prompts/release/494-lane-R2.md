NUMERIC CUTOVER - TEST FIXTURE MIGRATION (tasks #2280, #2031; owner decisions 2026-12-14: only the compact numeric wire exists, the named wire is deleted, SDK consumers never see numbers: the public APIs keep names and builders and the SDK maps names to numbers).

Context. Your base `numeric-cutover-int-2210` is master + the production cutover lanes: the Rust client defaults to the numeric codec (B1), the server entrances (native session, REST, token WS) accept ONLY numeric DbRequest bodies and reply numeric (B3), the shell/addon dial numeric (B6), the TS clients drop bodyCodec (B2). CI ran the tests on that tree: hundreds of tests that still SEND a named request or DECODE a reply with named serde now fail. The dominant failure texts are `decode response: Syntax("missing field `kind`")`, `missing field `op``, `invalid type: map, expected a string` and `numeric request required`: the test code speaks the retired named grammar. These are stale TEST fixtures, not production bugs; fix them.

How to work. (1) Find the SHARED helper(s) first: most failing tests go through a handful of common test helpers (a named request encoder, a named reply decoder, a fake server/frame builder). Fix the helper once to speak the numeric grammar through the production numeric writer/reader of the same crate (shamir-query-types wire preflight/codec: the numeric request lowering and `decode_db_response`-style strict readers; copy the idiom of an existing green numeric test such as the numeric dial tests), then check each remaining failing test individually. (2) A test whose SUBJECT is the retired named behaviour (named reply accepted, codec negotiation, named-vs-numeric comparison, 'legacy grant', 'mixed codec on one connection') is deleted, or turned into the strict refusal check when the refusal is observable on the current tree; say which in the report. Never weaken an assertion to make it pass, never add `#[ignore]`, never widen a bound. (3) Build every expected byte from the real encoders. (4) Do not edit production code unless a test proves a real defect: then make the narrowest fix and flag it loudly in the report. (5) Do not touch files outside your scope; list needed changes there instead.

Rules (binding): no builds, no tests, no cargo run, no npm; allowed locally only reading, `rustfmt --edition 2021` on changed `.rs` files and `python -I scripts/ci/check_layout.py` (at most 7 entries per folder, at most 1000 lines per file; new helper code goes into a new small file in the same test folder wired through the folder's manifest `mod.rs`; no inline `#[cfg(test)]` modules; imports at the top; no new `#[allow]`). Read every changed line as the compiler would (imports, privacy, moves, unused items under -D warnings, test-name clashes). No git mutation (no reset/checkout/clean/stash/restore/rm); never delete or move files (a deleted test = overwrite the file with its remaining content; if the whole file must go, empty it down to nothing useful only if its manifest line can be removed in the same change, otherwise report it).

Report (at most twelve lines): the shared helpers you fixed, how many failing tests each fix covered, tests deleted and why, rustfmt/layout exit codes, crates to gate, and what you could not verify.

YOUR SCOPE AND THE FAILING TESTS (from the CI log of the candidate; names are `crate  test-path`):
SCOPE R2: `crates/server/shamir-server/src/**` test code (the `tests/` folders and test modules under src/engine, src/boot, src/tests): the lib tests of crate shamir-server listed below.

shamir-server  engine::db_handler::activity::tests::busy_reread_tests::busy_reread_of_different_committing_transaction_answers_finished
shamir-server  engine::db_handler::activity::tests::busy_reread_tests::busy_reread_of_substituted_open_transaction_answers_finished
shamir-server  engine::db_handler::activity::tests::busy_reread_tests::idle_removal_after_original_is_gone_answers_finished_and_releases_once
shamir-server  engine::db_handler::activity::tests::cancel_release_tests::cancel_reply_awaits_the_record_lock_release
shamir-server  engine::db_handler::activity::tests::cancel_release_tests::registry_drop_release_after_close_is_not_lost
shamir-server  engine::db_handler::activity::tests::busy_reread_tests::idle_removal_of_different_committing_transaction_answers_finished
shamir-server  engine::db_handler::activity::tests::busy_reread_tests::idle_removal_of_same_committing_transaction_answers_committing
shamir-server  engine::db_handler::activity::tests::cancellation_tail_tests::cursor_id_reuse_during_handler_authorization_preserves_replacement
shamir-server  engine::db_handler::activity::tests::cancellation_tail_tests::decoded_request_counter_covers_cancellation_dispatches
shamir-server  engine::db_handler::activity::tests::busy_reread_tests::idle_removal_of_substituted_open_transaction_answers_finished_and_keeps_replacement
shamir-server  engine::db_handler::activity::tests::cancellation_tail_tests::same_user_cancel_refusal_is_audited
shamir-server  engine::db_handler::activity::tests::cancellation_tail_tests::cancel_during_facade_handoff_answers_already_committing
shamir-server  engine::db_handler::activity::tests::cancellation_tail_tests::cancel_release_survives_the_abort_of_the_cancel_dispatch
shamir-server  engine::db_handler::activity::tests::cancellation_tail_tests::successful_foreign_cancel_tx_is_audited
shamir-server  engine::db_handler::activity::tests::cancellation_tail_tests::tx_execute_with_taken_context_returns_typed_tx_not_found
shamir-server  engine::db_handler::activity::tests::cancellation_tests::every_cancel_operation_counts_its_outcome_exactly_once
shamir-server  engine::db_handler::activity::tests::cancellation_tests::operator_cancel_audit_writes_operation_target_and_outcome_only
shamir-server  engine::db_handler::activity::tests::cancellation_tail_tests::foreign_cancel_tx_removed_committing_reservation_answers_finished
shamir-server  engine::db_handler::activity::tests::commit_cleanup_tests::commit_after_repo_rename_and_recreation_is_refused_not_diverted
shamir-server  engine::db_handler::activity::tests::commit_cleanup_tests::commit_after_repo_rename_fails_typed_and_releases_the_locks
shamir-server  engine::db_handler::activity::tests::commit_cleanup_tests::denied_commit_releases_exactly_once
shamir-server  engine::db_handler::activity::tests::commit_cleanup_tests::drop_before_the_pipeline_releases
shamir-server  engine::db_handler::activity::tests::commit_cleanup_tests::drop_during_denial_release_still_releases
shamir-server  engine::db_handler::activity::tests::commit_cleanup_tests::pessimistic_writer_proceeds_after_owner_rollback
shamir-server  engine::db_handler::activity::tests::cancellation_tail_tests::stale_cancel_does_not_remove_reused_handle
shamir-server  engine::db_handler::activity::tests::commit_cleanup_tests::successful_commit_never_calls_the_releaser
shamir-server  engine::db_handler::activity::tests::cursor_removal_tests::cross_user_admin_cancel_blocks_nonfinal_page_publication
shamir-server  engine::db_handler::activity::tests::cursor_removal_tests::final_page_fetch_preserves_replacement_cursor
shamir-server  engine::db_handler::activity::tests::dispatch_drop_tests::dropped_dispatch_still_completes_the_release
shamir-server  engine::db_handler::activity::tests::tx_release_tests::a_repeated_release_is_harmless
shamir-server  engine::db_handler::activity::tests::tx_release_tests::a_late_release_never_frees_a_reacquired_lock
shamir-server  engine::db_handler::activity::tests::tx_release_tests::denied_commit_releases_record_locks
shamir-server  engine::db_handler::activity::tests::tx_release_tests::owner_rollback_releases_record_locks
shamir-server  engine::db_handler::activity::tests::tx_release_tests::reaper_releases_record_locks
shamir-server  engine::db_handler::activity::tests::tx_release_tests::renamed_database_still_releases_record_locks
shamir-server  engine::db_handler::activity::tests::tx_release_tests::request_in_flight_when_the_session_closes_still_releases
shamir-server  engine::db_handler::activity::tests::tx_release_tests::renamed_repository_still_releases_record_locks
shamir-server  engine::db_handler::activity::tests::tx_release_tests::session_close_releases_record_locks
shamir-server  engine::db_handler::tests::budget::byte_budget_exhaustion_tests::exhaustion_blocks_until_release
shamir-server  engine::db_handler::tests::budget::byte_budget_exhaustion_tests::release_on_simulated_write_error_recovers_budget
shamir-server  engine::db_handler::tests::budget::byte_budget_upfront_reserve_tests::execute_stashes_serialized_bytes_exactly_once_per_response
shamir-server  engine::db_handler::tests::budget::byte_budget_upfront_reserve_tests::shrink_reclaims_upfront_overreservation_through_execute
shamir-server  engine::db_handler::tests::budget::byte_budget_upfront_reserve_tests::wire_bytes_are_byte_identical_to_the_bytes_measured_for_the_budget
shamir-server  engine::db_handler::tests::budget::nested_wrappers::nested_duplicate_preflight_tests::rv_collections_da7d2cd3_handler_preflights_nested_duplicate_map_before_decode
shamir-server  engine::db_handler::tests::budget::nested_wrappers::nested_wrapper_budget_tests::for_each_nested_busy_same_op_with_capacity_succeeds
shamir-server  engine::db_handler::tests::budget::nested_wrappers::nested_wrapper_budget_tests::for_each_nested_busy_with_engine_byte_meter_on
shamir-server  engine::db_handler::tests::budget::rowwise_response_budget_tests::bounded_budget_charges_the_canonical_envelope_it_transmits
shamir-server  engine::db_handler::tests::budget::rowwise_response_budget_tests::concurrent_fixed_refusals_block_on_writer_reservations
shamir-server  engine::db_handler::tests::budget::rowwise_response_budget_tests::create_user_argon2_busy_stays_server_busy_under_one_byte_result_limit
shamir-server  engine::db_handler::tests::budget::rowwise_response_budget_tests::create_user_busy_inside_for_each_body_stays_server_busy_under_one_byte_result_limit
shamir-server  engine::db_handler::tests::budget::rowwise_response_budget_tests::create_user_busy_inside_sub_batch_child_stays_server_busy_under_one_byte_result_limit
shamir-server  engine::db_handler::tests::budget::rowwise_response_budget_tests::tiny_caller_result_cap_keeps_the_fixed_error_envelope_and_its_code
shamir-server  engine::db_handler::tests::budget::rowwise_response_budget_tests::tiny_caller_result_cap_refuses_a_long_non_canonical_diagnostic
shamir-server  engine::db_handler::tests::budget::rowwise_response_budget_tests::tiny_caller_result_cap_still_refuses_a_larger_data_reply
shamir-server  engine::db_handler::tests::cursor::cursor_byte_budget_tests::create_cursor_wire_bytes_are_byte_identical_to_a_fresh_reencode
shamir-server  engine::db_handler::tests::cursor::cursor_byte_budget_tests::cursor_page_budget_blocks_until_release
shamir-server  engine::db_handler::tests::cursor::cursor_byte_budget_tests::cursor_page_guard_released_on_simulated_write_error_recovers_budget
shamir-server  engine::db_handler::tests::cursor::cursor_byte_budget_tests::cursor_page_too_large_is_rejected_and_reserves_no_budget
shamir-server  engine::db_handler::tests::cursor::cursor_byte_budget_tests::fetch_next_page_too_large_leaves_cursor_bookmark_untouched
shamir-server  engine::db_handler::tests::cursor::cursor_byte_budget_tests::fetch_next_shrinks_upfront_reservation_to_actual_page_size
shamir-server  engine::db_handler::tests::cursor::cursor_byte_budget_tests::fetch_next_upfront_reserve_blocks_second_page_before_it_completes
shamir-server  engine::db_handler::tests::cursor::cursor_byte_budget_tests::fetch_next_wire_bytes_are_byte_identical_to_a_fresh_reencode
shamir-server  engine::db_handler::tests::cursor::cursor_byte_budget_tests::page_within_size_cap_is_accepted_and_still_acquires_budget
shamir-server  engine::db_handler::tests::cursor::cursor_byte_budget_tests::register_failure_does_not_leak_stale_cursor_page_bytes
shamir-server  engine::db_handler::activity::tests::cancellation_tail_tests::stale_cancel_of_removed_handle_answers_already_finished
shamir-server  engine::db_handler::tests::cursor::cursor_byte_budget_tests::unbounded_budget_and_unlimited_cap_is_a_pure_noop
shamir-server  engine::db_handler::tests::cursor::cursor_quarantine_tests::batch_read_refusal_is_identical_for_closed_and_absent_tables
shamir-server  engine::db_handler::tests::cursor::cursor_quarantine_tests::create_cursor_refused_while_repo_quarantined
shamir-server  engine::db_handler::tests::cursor::cursor_quarantine_tests::cursor_create_invalid_page_size_refusal_precedes_validation_for_closed_and_absent
shamir-server  engine::db_handler::tests::cursor::cursor_quarantine_tests::cursor_reads_healthy_and_non_replicated_repos_unaffected
shamir-server  engine::db_handler::tests::cursor::cursor_quarantine_tests::fetch_next_fails_closed_for_cursor_created_before_quarantine
shamir-server  engine::db_handler::tests::cursor::cursor_quarantine_tests::fetch_refusal_is_identical_for_revoked_and_dropped_tables_and_retires_cursor
shamir-server  engine::db_handler::tests::cursor::cursor_quarantine_tests::get_record_refuses_when_the_repo_is_quarantined_while_parked
shamir-server  engine::db_handler::tests::cursor::cursor_quarantine_tests::get_record_refusal_is_identical_for_closed_and_absent_tables
shamir-server  engine::db_handler::tests::cursor::cursor_quarantine_tests::owner_control_reads_the_seeded_row
shamir-server  engine::db_handler::tests::cursor::cursor_quarantine_tests::quarantined_get_record_refusal_is_identical_for_closed_and_absent_tables
shamir-server  engine::db_handler::tests::cursor::get_record_tests::get_record_allowed_once_all_levels_grant_read
shamir-server  engine::db_handler::tests::cursor::get_record_tests::get_record_byte_cap_does_not_mask_acl_denial
shamir-server  engine::db_handler::tests::cursor::get_record_tests::get_record_denied_present_table_and_absent_name_are_indistinguishable
shamir-server  engine::db_handler::tests::cursor::get_record_tests::get_record_denied_when_database_read_denied
shamir-server  engine::db_handler::tests::cursor::get_record_tests::get_record_exact_storage_key_returns_the_row
shamir-server  engine::db_handler::tests::cursor::get_record_tests::get_record_denied_when_table_read_denied
shamir-server  engine::db_handler::tests::cursor::get_record_tests::get_record_in_flight_cap_positive_control
shamir-server  engine::db_handler::activity::tests::commit_cleanup_tests::begin_binds_the_repository_it_opened_on
shamir-server  engine::db_handler::tests::cursor::get_record_tests::get_record_malformed_key_frame_is_invalid_request_at_the_handler
shamir-server  engine::db_handler::tests::cursor::get_record_tests::get_record_missing_parents_and_table_are_typed
shamir-server  engine::db_handler::tests::cursor::get_record_tests::get_record_never_creates_or_consumes_a_cursor
shamir-server  engine::db_handler::tests::cursor::get_record_tests::get_record_payload_id_string_is_not_the_lookup_key
shamir-server  engine::db_handler::tests::cursor::get_record_tests::get_record_quarantine_refusal_does_not_carry_the_stored_reason
shamir-server  engine::db_handler::tests::cursor::get_record_tests::get_record_quarantined_repo_is_resync_required
shamir-server  engine::db_handler::tests::cursor::get_record_tests::get_record_rejects_result_over_max_result_bytes
shamir-server  engine::db_handler::tests::cursor::get_record_tests::get_record_wrong_typed_id_is_typed_not_found
shamir-server  engine::db_handler::tests::cursor::handler::data_shape::null_order_mode_tests::missing_order_by_field_is_not_silently_dropped
shamir-server  engine::db_handler::tests::cursor::handler::data_shape::null_order_mode_tests::nan_order_by_value_forces_offset_mode_no_loss
shamir-server  engine::db_handler::tests::cursor::handler::data_shape::null_order_mode_tests::null_order_by_value_asc_is_not_silently_dropped
shamir-server  engine::db_handler::tests::cursor::handler::data_shape::null_order_mode_tests::null_probe_regression_non_null_column_stays_keyset
shamir-server  engine::db_handler::tests::cursor::handler::data_shape::schema_null_probe_tests::ddl_schema_on_empty_table_reaches_keyset_mode
shamir-server  engine::db_handler::tests::cursor::handler::data_shape::schema_null_probe_tests::mixed_type_order_by_column_no_longer_silently_drops_rows
shamir-server  engine::db_handler::tests::cursor::handler::data_shape::schema_null_probe_tests::schema_bound_after_mixed_type_data_still_falls_back_to_offset
shamir-server  engine::db_handler::tests::cursor::handler::data_shape::schema_null_probe_tests::schema_typed_nullable_int_composes_with_existing_null_probe
shamir-server  engine::db_handler::tests::cursor::handler::data_shape::schema_null_probe_tests::upsert_identical_rule_preserves_keyset_safe_proof
shamir-server  engine::db_handler::tests::cursor::handler::data_shape::typed_value_fallback_tests::big_order_by_value_now_forces_offset_mode_no_hard_error
shamir-server  engine::db_handler::tests::cursor::handler::data_shape::typed_value_fallback_tests::bin_order_by_value_now_forces_offset_mode_no_silent_drop
shamir-server  engine::db_handler::tests::cursor::handler::data_shape::typed_value_fallback_tests::bool_order_by_regression_uses_real_keyset_seek
shamir-server  engine::db_handler::tests::cursor::handler::data_shape::typed_value_fallback_tests::dec_order_by_value_now_forces_offset_mode_no_hard_error
shamir-server  engine::db_handler::tests::cursor::handler::data_shape::typed_value_fallback_tests::f64_order_by_regression_paginates_correctly_via_offset
shamir-server  engine::db_handler::tests::cursor::handler::data_shape::typed_value_fallback_tests::int_order_by_regression_still_uses_real_keyset_seek
shamir-server  engine::db_handler::tests::cursor::handler::data_shape::typed_value_fallback_tests::list_order_by_value_now_forces_offset_mode_no_silent_drop
shamir-server  engine::db_handler::tests::cursor::handler::data_shape::typed_value_fallback_tests::schema_typed_f64_order_by_still_forces_offset_mode
shamir-server  engine::db_handler::tests::cursor::handler::data_shape::typed_value_fallback_tests::schema_typed_int_required_order_by_uses_keyset_mode
shamir-server  engine::db_handler::tests::cursor::handler::data_shape::typed_value_fallback_tests::schemaless_table_order_by_forces_offset_mode
shamir-server  engine::db_handler::tests::cursor::handler::data_shape::typed_value_fallback_tests::str_order_by_regression_still_uses_real_keyset_seek
shamir-server  engine::db_handler::tests::cursor::handler::lifecycle::index_seek_tests::create_cursor_pins_index_seek_for_eligible_query_not_for_ineligible
shamir-server  engine::db_handler::tests::cursor::handler::lifecycle::index_seek_tests::index_seek_desc_direction_parity
shamir-server  engine::db_handler::tests::cursor::handler::lifecycle::index_seek_tests::index_seek_falls_back_to_offset_on_concurrent_write_and_stays_there
shamir-server  engine::db_handler::tests::cursor::handler::lifecycle::index_seek_tests::index_seek_offset_fallback_holds_permanently_across_page_3
shamir-server  engine::db_handler::tests::cursor::handler::lifecycle::lifecycle_permission_tests::background_reaper_evicts_idle_cursor
shamir-server  engine::db_handler::tests::cursor::handler::lifecycle::lifecycle_permission_tests::cancel_cursor_mid_scroll_then_fetch_is_clean_error
shamir-server  engine::db_handler::tests::cursor::handler::lifecycle::lifecycle_permission_tests::cancel_unknown_cursor_is_not_an_error
shamir-server  engine::db_handler::tests::cursor::handler::lifecycle::lifecycle_permission_tests::create_cursor_allows_owner
shamir-server  engine::db_handler::tests::cursor::handler::lifecycle::lifecycle_permission_tests::create_cursor_evaluates_select_expression
shamir-server  engine::db_handler::tests::cursor::handler::lifecycle::lifecycle_permission_tests::create_cursor_denies_non_owner_without_grant
shamir-server  engine::db_handler::tests::cursor::handler::lifecycle::lifecycle_permission_tests::create_cursor_over_empty_table_is_not_registered
shamir-server  engine::db_handler::tests::cursor::handler::lifecycle::lifecycle_permission_tests::create_cursor_rejects_asof_temporal_not_silently_downgraded
shamir-server  engine::db_handler::tests::cursor::handler::lifecycle::lifecycle_permission_tests::create_cursor_rejects_with_version_true
shamir-server  engine::db_handler::tests::cursor::handler::lifecycle::lifecycle_permission_tests::create_cursor_rejects_past_per_session_cap
shamir-server  engine::db_handler::tests::cursor::handler::lifecycle::lifecycle_permission_tests::create_fetch_cancel_happy_path_paginates_all_rows
shamir-server  engine::db_handler::tests::cursor::handler::lifecycle::lifecycle_permission_tests::cursor_does_not_observe_a_write_committed_after_creation
shamir-server  engine::db_handler::tests::cursor::handler::lifecycle::lifecycle_permission_tests::exhausted_first_page_cursors_never_exhaust_the_session_cap
shamir-server  engine::db_handler::tests::cursor::handler::lifecycle::lifecycle_permission_tests::fetch_next_after_db_dropped_mid_scroll_surfaces_unknown_table_not_unknown_db
shamir-server  engine::db_handler::tests::cursor::handler::lifecycle::lifecycle_permission_tests::fetch_next_against_never_registered_exhausted_cursor_is_clean_not_found
shamir-server  engine::db_handler::tests::cursor::handler::lifecycle::lifecycle_permission_tests::fetch_next_denies_after_permission_revoked_mid_scroll
shamir-server  engine::db_handler::tests::cursor::handler::lifecycle::lifecycle_permission_tests::idle_timeout_eviction_then_fetch_returns_expired
shamir-server  engine::db_handler::tests::cursor::handler::lifecycle::lifecycle_permission_tests::multi_page_first_page_is_still_registered
shamir-server  engine::db_handler::tests::cursor::handler::pagination::offset_snapshot_tests::cursor_keeps_pinned_value_for_a_row_updated_mid_scroll
shamir-server  engine::db_handler::tests::cursor::handler::pagination::offset_snapshot_tests::cursor_still_returns_a_row_deleted_mid_scroll
shamir-server  engine::db_handler::tests::cursor::handler::pagination::offset_snapshot_tests::keyset_eligible_but_unprojected_order_by_field_falls_back_to_offset_correctly
shamir-server  engine::db_handler::tests::cursor::handler::pagination::offset_snapshot_tests::offset_path_concurrent_fetch_next_same_cursor_serializes_disjoint_pages
shamir-server  engine::db_handler::tests::cursor::handler::pagination::offset_snapshot_tests::offset_path_multi_column_order_by_falls_back_correctly
shamir-server  engine::db_handler::tests::cursor::handler::pagination::offset_snapshot_tests::offset_path_no_order_by_full_pagination_every_row_once
shamir-server  engine::db_handler::tests::cursor::handler::pagination::offset_snapshot_tests::offset_path_varying_page_size_across_fetch_next_calls
shamir-server  engine::db_handler::tests::cursor::handler::pagination::page_size_keyset_tests::create_cursor_rejects_page_size_above_configured_max
shamir-server  engine::db_handler::tests::cursor::handler::pagination::page_size_keyset_tests::create_cursor_rejects_page_size_zero
shamir-server  engine::db_handler::tests::cursor::handler::pagination::page_size_keyset_tests::fetch_next_explicit_page_size_still_overrides_default
shamir-server  engine::db_handler::tests::cursor::handler::pagination::page_size_keyset_tests::fetch_next_omitted_page_size_uses_create_cursor_default
shamir-server  engine::db_handler::tests::cursor::handler::pagination::page_size_keyset_tests::fetch_next_rejects_page_size_above_configured_max
shamir-server  engine::db_handler::tests::cursor::handler::pagination::page_size_keyset_tests::fetch_next_rejects_page_size_zero_and_cursor_survives
shamir-server  engine::db_handler::tests::cursor::handler::pagination::page_size_keyset_tests::keyset_ceiling_transition_to_offset_mode_is_exactly_once
shamir-server  engine::db_handler::tests::cursor::handler::pagination::page_size_keyset_tests::keyset_heavy_duplication_no_loss_no_duplication_across_page_sizes
shamir-server  engine::db_handler::tests::cursor::handler::pagination::page_size_keyset_tests::keyset_no_ties_regression_every_row_returned_once_in_order
shamir-server  engine::db_handler::tests::cursor::handler::pagination::page_size_keyset_tests::keyset_pagination_mode_pinned_at_creation_stays_stable
shamir-server  engine::db_handler::tests::cursor::handler::pagination::page_size_keyset_tests::keyset_tie_run_exactly_one_page_boundary_no_loss
shamir-server  engine::db_handler::tests::cursor::handler::pagination::page_size_keyset_tests::keyset_tie_run_exceeding_ceiling_does_not_livelock
shamir-server  engine::db_handler::tests::cursor::handler::pagination::page_size_keyset_tests::keyset_tie_run_larger_than_one_page_uses_bounded_retry
shamir-server  engine::db_handler::tests::cursor::handler::pagination::pagination_edge_tests::create_cursor_against_unknown_db_reports_unknown_db
shamir-server  engine::db_handler::tests::cursor::handler::pagination::pagination_edge_tests::create_cursor_against_unknown_repo_reports_unknown_repo_not_unknown_db
shamir-server  engine::db_handler::tests::cursor::handler::pagination::pagination_edge_tests::create_cursor_exact_multiple_result_has_more_false_on_first_page
shamir-server  engine::db_handler::tests::cursor::handler::pagination::pagination_edge_tests::create_cursor_then_fetch_next_offset_path_peek_row_not_skipped_or_duplicated
shamir-server  engine::db_handler::tests::cursor::handler::pagination::pagination_edge_tests::fetch_next_offset_path_exact_multiple_result_no_spurious_empty_page
shamir-server  engine::db_handler::tests::cursor::handler::pagination::pagination_edge_tests::fetch_next_offset_path_multi_page_drain_peek_rows_not_skipped_or_duplicated
shamir-server  engine::db_handler::tests::cursor::handler::pagination::pagination_edge_tests::keyset_path_exact_multiple_result_still_correct_untouched_by_this_task
shamir-server  engine::db_handler::tests::cursor::handler::pagination::pagination_edge_tests::fetch_next_offset_path_non_multiple_result_unchanged
shamir-server  engine::db_handler::tests::cursor::handler::pagination::pagination_edge_tests::mid_scroll_drop_table_produces_clean_error_not_stale_reads
shamir-server  engine::db_handler::tests::cursor::handler::terminal::atomic_terminal_close_tests::admin_close_claimed_after_nonfinal_page_build_prevents_publication
shamir-server  engine::db_handler::tests::cursor::handler::terminal::atomic_terminal_close_tests::close_between_lookup_and_state_lock_rejects_fetch
shamir-server  engine::db_handler::tests::cursor::handler::terminal::atomic_terminal_close_tests::close_waits_for_page_state_lock_and_removes_once
shamir-server  engine::db_handler::tests::cursor::handler::terminal::atomic_terminal_close_tests::concurrent_double_close_has_one_cleanup_and_observes_the_loser
shamir-server  engine::db_handler::tests::cursor::handler::terminal::atomic_terminal_close_tests::owner_close_claimed_after_nonfinal_page_build_prevents_publication
shamir-server  engine::db_handler::tests::cursor::handler::terminal::session_cleanup_terminal_tests::session_cleanup_wins_the_terminal_removal_and_the_fetch_answers_not_found
shamir-server  engine::db_handler::tests::cursor::handler::terminal::stash_discard_terminal_tests::losing_terminal_fetch_discards_the_stashed_page_on_the_wire
shamir-server  engine::db_handler::tests::cursor::handler::terminal::stash_discard_terminal_tests::winning_terminal_fetch_returns_the_page_through_the_stash_scope
shamir-server  engine::db_handler::tests::cursor::handler::terminal::terminal_state_tests::concurrent_close_prevents_final_page_from_returning_after_removal
shamir-server  engine::db_handler::tests::cursor::handler::terminal::terminal_state_tests::terminal_removal_pause_positive_control_returns_final_page
shamir-server  engine::db_handler::tests::cursor::handler::terminal::terminal_state_tests::second_fetch_cannot_observe_or_report_the_final_page_twice
shamir-server  engine::db_handler::tests::cursor::identity::create_cursor_identity_tests::create_cursor_positive_control_still_opens_when_unchanged
shamir-server  engine::db_handler::tests::cursor::identity::create_cursor_identity_tests::create_cursor_refuses_when_the_table_is_replaced_during_creation
shamir-server  engine::db_handler::tests::cursor::identity::fetch_identity_tests::fetch_next_identity_pause_positive_control_still_serves_the_page
shamir-server  engine::db_handler::tests::cursor::identity::fetch_identity_tests::fetch_next_refuses_when_the_table_is_replaced_during_the_fetch
shamir-server  engine::db_handler::tests::cursor::identity::get_record_authz_tests::cell_growth_tests::batch_reads_of_unknown_tables_do_not_grow_catalogue_cells
shamir-server  engine::db_handler::tests::cursor::identity::get_record_authz_tests::cell_growth_tests::cursor_creates_over_unknown_tables_do_not_grow_catalogue_cells
shamir-server  engine::db_handler::tests::cursor::identity::get_record_authz_tests::cell_growth_tests::get_record_absent_and_closed_tables_are_never_server_busy_under_saturated_slot
shamir-server  engine::db_handler::tests::cursor::identity::get_record_authz_tests::get_record_granted_control_returns_the_seeded_row_after_parking
shamir-server  engine::db_handler::tests::cursor::identity::get_record_authz_tests::get_record_refuses_over_long_names_without_echoing_them
shamir-server  engine::db_handler::tests::cursor::identity::get_record_authz_tests::get_record_refuses_when_a_legacy_table_is_replaced_by_a_legacy_registration
shamir-server  engine::db_handler::tests::cursor::identity::get_record_authz_tests::get_record_refuses_when_table_read_is_revoked_while_parked_on_budget
shamir-server  engine::db_handler::tests::cursor::identity::get_record_authz_tests::get_record_refuses_when_the_authorized_table_is_replaced_while_parked
shamir-server  engine::db_handler::tests::cursor::identity::get_record_authz_tests::get_record_reports_unknown_table_when_the_table_is_dropped_while_parked
shamir-server  engine::db_handler::tests::cursor::identity::get_record_authz_tests::missing_table_names_do_not_grow_the_catalogue_cells
shamir-server  engine::db_handler::tests::cursor::identity::get_record_identity_tests::get_record_identity_pause_positive_control_returns_the_seeded_row
shamir-server  engine::db_handler::tests::cursor::identity::get_record_identity_tests::get_record_refuses_when_the_table_is_replaced_between_precheck_and_acquisition
shamir-server  engine::db_handler::tests::handlers::activity::activity_privacy_tests::activity_privacy_no_literals_or_credentials
shamir-server  engine::db_handler::tests::handlers::activity::activity_privacy_tests::budget_parked_target_keeps_cancelled_error_at_tiny_result_cap
shamir-server  engine::db_handler::tests::handlers::activity::operator_status_tests::status_emits_one_names_only_audit_record
shamir-server  engine::db_handler::tests::handlers::activity::operator_status_tests::status_logs_slow_query_past_the_threshold_and_not_when_disabled
shamir-server  engine::db_handler::tests::handlers::activity::operator_status_tests::status_refusal_emits_no_audit_record
shamir-server  engine::db_handler::tests::handlers::activity::operator_status_tests::status_refuses_when_the_result_cap_is_exceeded
shamir-server  engine::db_handler::tests::handlers::activity::operator_status_tests::status_takes_the_application_request_slot
shamir-server  engine::db_handler::tests::handlers::activity::operator_status_tests::status_requires_superuser_and_boot_context
shamir-server  engine::db_handler::tests::handlers::activity::read_outcome_audit_tests::create_cursor_refusal_emits_security_event
shamir-server  engine::db_handler::tests::handlers::activity::read_outcome_audit_tests::fetch_next_registry_refusal_emits_security_event
shamir-server  engine::db_handler::tests::handlers::activity::read_outcome_audit_tests::get_record_logs_slow_query_past_the_threshold_and_not_when_disabled
shamir-server  engine::db_handler::tests::handlers::activity::read_outcome_audit_tests::get_record_emits_one_names_only_audit_record
shamir-server  engine::db_handler::tests::handlers::activity::read_outcome_audit_tests::get_record_refusal_emits_one_security_audit_record
shamir-server  engine::db_handler::tests::handlers::activity::read_outcome_audit_tests::non_read_refusal_emits_no_refused_read_event
shamir-server  engine::db_handler::tests::handlers::activity::read_outcome_audit_tests::refused_fetch_after_table_acl_revocation_audits_original_scope
shamir-server  engine::db_handler::tests::handlers::activity::read_outcome_audit_tests::successful_cursor_creation_emits_no_security_refusal_event
shamir-server  engine::db_handler::tests::handlers::activity::shape_stats_tests::cancelled_reset_does_not_wipe
shamir-server  engine::db_handler::tests::handlers::activity::shape_stats_tests::permission_denial_shapes
shamir-server  engine::db_handler::tests::handlers::activity::shape_stats_tests::shape_stats_lifecycle_and_single_reset_audit_record
shamir-server  engine::db_handler::tests::handlers::activity::shape_stats_tests::shape_stats_limits_order_and_typed_refusals
shamir-server  engine::db_handler::tests::handlers::activity::shape_stats_tests::wiped_reset_refuses_a_late_cancel
shamir-server  engine::db_handler::tests::handlers::subscribe_handler_tests::activation_revalidates_cap_skipped_source_via_request_handler
shamir-server  engine::db_handler::tests::handlers::subscribe_handler_tests::activation_revalidates_reserved_source_via_request_handler
shamir-server  engine::db_handler::tests::handlers::subscribe_handler_tests::activation_revalidates_nested_source_via_request_handler
shamir-server  engine::db_handler::tests::handlers::token_admin::audit::audit_records_delegated_actor_transport_and_eight_byte_session_prefix
shamir-server  engine::db_handler::tests::handlers::token_admin::delegation::foreign_revoke_hides_existence_from_non_superuser_and_requires_admin_hmac
shamir-server  engine::db_handler::tests::handlers::token_admin::audit::token_mutations_emit_secret_free_audit_events_and_correct_counters
shamir-server  engine::db_handler::tests::handlers::token_admin::delegation::foreign_revoke_user_requires_superuser_and_hmac
shamir-server  engine::db_handler::tests::handlers::token_admin::delegation::non_superuser_cannot_create_or_list_for_another_user
shamir-server  engine::db_handler::tests::handlers::token_admin::delegation::superuser_delegated_create_requires_valid_confirmation_hmac
shamir-server  engine::db_handler::tests::handlers::token_admin::delegation::revoked_label_can_be_reused_with_new_id_and_bearer
shamir-server  engine::db_handler::tests::handlers::token_admin::delegation::superuser_delegated_create_for_unknown_user_returns_not_found
shamir-server  engine::db_handler::tests::handlers::token_admin::delegation::superuser_delegated_list_for_unknown_user_returns_not_found
shamir-server  engine::db_handler::tests::handlers::token_admin::delegation::superuser_delegated_list_requires_confirmation_hmac
shamir-server  engine::db_handler::tests::handlers::token_admin::delegation::superuser_self_revoke_needs_no_hmac_and_invalidates_bearer
shamir-server  engine::db_handler::tests::handlers::token_admin::delegation::superuser_self_user_revoke_needs_no_hmac_and_invalidates_bearer
shamir-server  engine::db_handler::tests::handlers::token_admin::self_service::browser_binding_blocks_creation_but_not_read_or_revoke
shamir-server  engine::db_handler::tests::handlers::token_admin::self_service::disabled_self_service_only_blocks_creation
shamir-server  engine::db_handler::tests::handlers::token_admin::self_service::self_create_defaults_once_lists_no_secret_and_revoke_invalidates_bearer
shamir-server  engine::db_handler::tests::handlers::token_admin::self_service::self_create_enforces_labels_ttl_default_maximum_and_per_user_limit
shamir-server  engine::db_handler::tests::handlers::token_admin::session_policy::foreign_token_revoke_by_non_superuser_is_token_not_found
shamir-server  engine::db_handler::tests::handlers::token_admin::session_policy::self_revoke_user_with_explicit_and_omitted_owner_needs_no_hmac
shamir-server  engine::db_handler::tests::handlers::token_admin::session_policy::read_only_node_rejects_mutations_but_allows_list
shamir-server  engine::db_handler::tests::handlers::token_admin::session_policy::token_origin_is_denied_for_all_four_administration_requests
shamir-server  engine::db_handler::tests::handlers::visibility_handler_tests::visibility_wire_authorization_overrides_and_legacy_gate
shamir-server  engine::db_handler::tests::misc::invalid_request_tests::control_unmutated_batch_decodes_and_reaches_db_layer
shamir-server  engine::db_handler::tests::handlers::visibility_handler_tests::configured_zero_as_of_budget_reaches_real_server_execution
shamir-server  engine::db_handler::tests::misc::invalid_request_tests::handler_rejects_unknown_batch_key_as_invalid_request
shamir-server  engine::db_handler::tests::misc::invalid_request_tests::named_decode_failure_replies_today_named_error_bytes
shamir-server  engine::db_handler::tests::misc::invalid_request_tests::named_ping_replies_exact_named_pong_bytes
shamir-server  engine::db_handler::tests::misc::invalid_request_tests::unclassifiable_body_replies_named_invalid_request
shamir-server  engine::db_handler::tests::misc::p1064_ddl_op_status_acl_tests::get_ddl_op_status_allows_authorized_owner
shamir-server  engine::db_handler::tests::misc::p1064_ddl_op_status_acl_tests::get_ddl_op_status_denies_unauthorized_actor_with_correct_op_id
shamir-server  engine::db_handler::tests::misc::p1064_ddl_op_status_acl_tests::get_ddl_op_status_unauthorized_response_indistinguishable_from_unknown_op_id
shamir-server  engine::db_handler::tests::misc::p1064_ddl_op_status_acl_tests::invalid_op_id_refusal_is_identical_for_closed_and_absent_tables
shamir-server  engine::db_handler::tests::misc::p1064_ddl_op_status_acl_tests::rv_db_48da8907_missing_table_status_uses_unknown_table_code
shamir-server  engine::db_handler::tests::misc::record_id_wire_roundtrip_tests::rv_query_types_a984dfed_poll_by_response_string_through_handler
shamir-server  engine::db_handler::tests::misc::tx_execute_lifecycle_tests::vis1_legacy_requests_reject_before_writes_and_commit_consumption
shamir-server  engine::db_handler::tests::policy::activity_follower_view_tests::follower_all_scope_follows_the_permission_split
shamir-server  engine::db_handler::tests::policy::activity_follower_view_tests::follower_allows_own_scope_listing
shamir-server  engine::db_handler::tests::policy::activity_follower_view_tests::follower_allows_unsigned_cancel_request
shamir-server  engine::db_handler::tests::policy::commit_visibility_policy_tests::invalid_commit_policy_consumes_owned_handle_but_version_and_owner_gates_do_not
shamir-server  engine::db_handler::tests::policy::commit_visibility_policy_tests::execute_validates_all_overrides_before_writes_and_default_strict_is_not_forbidden
shamir-server  engine::db_handler::tests::policy::commit_visibility_policy_tests::pending_commit_consumes_handle_releases_snapshot_and_reconciles_over_wire
shamir-server  engine::db_handler::tests::policy::commit_visibility_policy_tests::recursive_body_invalid_overrides_fail_closed_before_writes
shamir-server  engine::db_handler::tests::policy::commit_visibility_policy_tests::tx_execute_still_rejects_commit_only_options_without_consuming_handle
shamir-server  engine::db_handler::tests::policy::commit_visibility_policy_tests::zero_bounded_transactional_execute_returns_pending_receipt_over_wire
shamir-server  engine::db_handler::tests::receipts::disconnect_cancel_tests::enrolled_mutation_refused_during_authorization_answers_the_real_refusal
shamir-server  engine::db_handler::tests::receipts::handler_tests::bounded_startup_default_applies_and_pending_reservation_shrinks_then_releases
shamir-server  engine::db_handler::tests::receipts::subscription_ack_tests::default_selector_numeric_request_emits_typed_grant_bytes
shamir-server  engine::db_handler::tests::receipts::subscription_oracles::ack_limit_tests::ack_at_the_exact_measured_limit_is_accepted_gate_released_slot_stays
shamir-server  engine::db_handler::tests::receipts::subscription_oracles::ack_limit_tests::ack_one_byte_over_the_measured_limit_refuses_and_cleans_every_reservation
shamir-server  engine::db_handler::tests::policy::limits::pull_cap_tests::wire_oversized_event_limit_returns_ordered_cap_and_resumes
shamir-server  engine::db_handler::tests::receipts::subscription_oracles::request_denial_tests::whole_request_denied_when_the_denied_source_follows_the_granted_subscribe
shamir-server  engine::db_handler::tests::receipts::subscription_oracles::request_denial_tests::whole_request_denied_when_the_denied_source_precedes_the_granted_subscribe
shamir-server  engine::db_handler::tests::repo_audit::tests::foreach_execution_audits_each_alter_iteration
shamir-server  engine::db_handler::tests::repo_audit::tests::interactive_tx_execute_audits_successful_alter_before_failure_and_rollback
shamir-server  engine::db_handler::tests::repo_audit::tests::nested_batch_alter_is_audited
shamir-server  engine::db_handler::tests::repo_audit::tests::observer_audits_effective_policy_even_when_result_is_suppressed
shamir-server  engine::db_handler::tests::repo_audit::tests::permission_and_invalid_alters_emit_no_audit_event
shamir-server  engine::db_handler::tests::repo_audit::tests::successful_alter_is_audited_before_a_later_batch_failure
shamir-server  engine::server::server_launcher::tests::activity_gauge_binding_tests::activity_gauges_scrape_live_counts_from_the_production_boot_handler
shamir-server  engine::db_handler::tests::policy::limits::pull_cap_tests::wire_byte_budget_returns_nonempty_prefix_and_resumes
shamir-server  engine::server::server_launcher::tests::cancel::cancel_counter_tests::launcher_scrapes_cancellation_counters_per_result
shamir-server  engine::subscriptions::tests::bridge::bridge_codec_reactive_tests::reactive_batch_failure_is_visible_and_per_codec
shamir-server  engine::subscriptions::tests::bridge::bridge_codec_reactive_tests::reactive_batch_success_payloads_stay_per_codec
shamir-server  engine::subscriptions::tests::bridge::bridge_ordering_tests::snapshot_handoff_uses_pre_query_cut_and_preserves_ready_order
shamir-server  engine::subscriptions::tests::bridge::bridge_ordering_tests::many_real_bridges_reuse_filters_and_resume_inclusively
shamir-server  engine::subscriptions::tests::bridge::bridge_snapshot_cut_tests::committed_after_s_is_journal_only
shamir-server  engine::subscriptions::tests::bridge::bridge_snapshot_cut_tests::committed_through_s_is_snapshot_only
shamir-server  engine::subscriptions::tests::bridge::bridge_snapshot_cut_tests::concurrent_named_and_numeric_bridges_decode_records_and_keys
shamir-server  engine::subscriptions::tests::bridge::bridge_snapshot_cut_tests::concurrent_numeric_and_named_bridges_decode_keys_and_records_reverse_order
shamir-server  engine::subscriptions::tests::bridge::bridge_snapshot_cut_tests::resume_precedes_snapshot_ready_and_live
shamir-server  engine::subscriptions::tests::bridge::bridge_snapshot_cut_tests::snapshot_preserves_actor_filters_and_authorization
shamir-server  engine::subscriptions::tests::bridge::bridge_snapshot_cut_tests::two_targets_share_s
shamir-server  engine::subscriptions::tests::quarantine::quarantine_termination_tests::live_bridge_terminates_on_quarantine_and_stops_delivery
shamir-server  tests::boot::bootstrap::bootstrap_rotation_changepw_tests::change_password_still_works_after_bootstrap_rotation
shamir-server  tests::engine::connection::ws::token_loop_tests::real_token_loop_handles_requests_limits_rate_and_cleans_up
shamir-server  tests::engine::hostile_input::entry_dispatch::dispatch_fuzz_tests::accepted_seed_control_reaches_db_layer
shamir-server  tests::engine::hostile_input::entry_dispatch::dispatch_fuzz_tests::deep_nested_where_value_decodes_within_stack_budget
shamir-server  tests::engine::hostile_input::entry_dispatch::dispatch_fuzz_tests::empty_every_prefix_and_every_replacement_refuse_typed
shamir-server  tests::engine::hostile_input::entry_dispatch::dispatch_fuzz_tests::random_bodies_refuse_typed
shamir-server  tests::engine::hostile_input::entry_dispatch::dispatch_fuzz_tests::request_above_encoded_depth_cap_refuses_typed_before_recursion
shamir-server  tests::engine::hostile_input::entry_dispatch::dispatch_fuzz_tests::request_at_encoded_depth_cap_traverses_gate_on_nominal_stack
shamir-server  tests::observability::rest_executor_tests::executor_counts_only_post_auth_bucket_rejections
shamir-server  tests::observability::rest_executor_tests::executor_denies_rest_scope_requests_before_native_dispatch_or_audit
shamir-server  tests::observability::rest_executor_tests::executor_enforces_read_only_database_and_rest_transaction_scope
shamir-server  tests::observability::rest_executor_tests::executor_ping_returns_pong_and_malformed_bytes_are_400
shamir-server  tests::observability::rest_executor_tests::executor_read_only_token_denies_ddl_with_forbidden
shamir-server  tests::observability::rest_executor_tests::executor_retains_byte_budget_hold_until_outcome_is_dropped
shamir-server  tests::observability::rest_executor_tests::executor_visibility_and_ddl_status_engine_errors_remain_http_200
shamir-server  tests::observability::rest_executor_tests::successful_auth_and_scope_denial_use_separate_metrics

SAMPLE PANICS (crate test, then message):
shamir-server engine::db_handler::activity::tests::busy_reread_tests::busy_reread_of_different_committing_transaction_answers_finished
  called `Result::unwrap()` on an `Err` value: Syntax("missing field `kind`")
    stack backtrace:
       0: __rustc::rust_begin_unwind

shamir-server engine::db_handler::activity::tests::busy_reread_tests::busy_reread_of_substituted_open_transaction_answers_finished
  called `Result::unwrap()` on an `Err` value: Syntax("missing field `kind`")
    stack backtrace:
       0: __rustc::rust_begin_unwind

shamir-server engine::db_handler::activity::tests::busy_reread_tests::idle_removal_after_original_is_gone_answers_finished_and_releases_once
  called `Result::unwrap()` on an `Err` value: Syntax("missing field `kind`")
    stack backtrace:
       0: __rustc::rust_begin_unwind

shamir-server engine::db_handler::activity::tests::cancel_release_tests::cancel_reply_awaits_the_record_lock_release
  decode reply: Syntax("missing field `kind`")
    stack backtrace:
       0: __rustc::rust_begin_unwind

shamir-server engine::db_handler::activity::tests::cancel_release_tests::registry_drop_release_after_close_is_not_lost
  decode reply: Syntax("missing field `kind`")
    stack backtrace:
       0: __rustc::rust_begin_unwind

shamir-server engine::db_handler::activity::tests::busy_reread_tests::idle_removal_of_different_committing_transaction_answers_finished
  called `Result::unwrap()` on an `Err` value: Syntax("missing field `kind`")
    stack backtrace:
       0: __rustc::rust_begin_unwind

shamir-server engine::db_handler::activity::tests::busy_reread_tests::idle_removal_of_same_committing_transaction_answers_committing
  called `Result::unwrap()` on an `Err` value: Syntax("missing field `kind`")
    stack backtrace:
       0: __rustc::rust_begin_unwind

shamir-server engine::db_handler::activity::tests::cancellation_tail_tests::cursor_id_reuse_during_handler_authorization_preserves_replacement
  called `Result::unwrap()` on an `Err` value: Syntax("missing field `kind`")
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
