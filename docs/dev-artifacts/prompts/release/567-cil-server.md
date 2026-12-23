Lane CIFIX (numeric cutover candidate, CI loop): the full-tier CI of PR 711 (base: this worktree = candidate branch numeric-cutover-int-2210) failed the Ubuntu job `cargo test lib` with the tests listed at the end. The candidate wire is numeric-only: the session envelope is a positional array (request [0, sid bin, rid, req bin], response [1, rid, res bin], error [2, rid or nil, string], push [3, payload]; see crates/net/shamir-connect/src/common/messages/envelope.rs and its tests), DB bodies are numeric (wire_encode/wire_decode in shamir-query-types), service replies are typed records (TypedReply), subscription grants are the numeric SubscriptionResultValue tags. For EACH failure decide from the code whether the TEST is stale (fix it to the real contract, keeping the assertion's meaning: never weaken, delete, skip or #[ignore] a test) or PRODUCTION is wrong (fix production and say so in the report). You cannot run tests: trace by reading the production path and the test as the runner would; fix the whole class, not only the first line (other tests of the same helper fail the same way). Keep every file under 1000 lines and every folder at 7 entries (new files go into a subfolder module); never move or delete files (write the corrected file in place or a new one and name any old path to remove). rustfmt --edition 2021 every changed Rust file; python -I scripts/ci/check_layout.py. The orchestrator gates the crates you touch with clippy -D warnings --all-targets (shamir-e2e, shamir-server, shamir-connect, shamir-client, shamir-server-security): re-read every touched file as the compiler would (imports first, lost imports are the most frequent error). Budget 75 minutes. Report max 14 lines: for each test group stale-test or production-bug, files changed, exit codes of your checks, tests you could not resolve and why.

LANE-SPECIFIC FACTS AND FAILURES:
Crates shamir-server (lib tests, 41 failures: engine::subscriptions bridge tests, db_handler policy tests, tests::schema_migration, tests::runtime, boot) and shamir-server-security (5: security::perimeter). Group the failures by shared helper and fix each group once; the bridge/subscription tests were rewritten by the R8b/R8d lanes against SubscriptionPush frames and never ran: verify them against the real production bridge code.

=== CI failures (crate, test, panic site, message; paths repo-relative) ===
## shamir-server engine::db_handler::activity::tests::cancellation_tests::cancel_refusal_replies_while_durable_audit_gate_is_held
thread 'engine::db_handler::activity::tests::cancellation_tests::cancel_refusal_replies_while_durable_audit_gate_is_held' (96890) panicked at crates/server/shamir-server/src/engine/db_handler/repo_adm
   called `Result::unwrap()` on an `Err` value: InvalidIdentifier
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::db_handler::tests::budget::byte_budget_exhaustion_tests::release_on_simulated_write_error_recovers_budget
thread 'engine::db_handler::tests::budget::byte_budget_exhaustion_tests::release_on_simulated_write_error_recovers_budget' (97741) panicked at crates/server/shamir-server/src/engine/db_handler/tests/b
   assertion failed: budget.used() >= one_response
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::db_handler::tests::budget::nested_wrappers::nested_duplicate_preflight_tests::rv_collections_da7d2cd3_handler_preflights_nested_duplicate_map_before_decode
thread 'engine::db_handler::tests::budget::nested_wrappers::nested_duplicate_preflight_tests::rv_collections_da7d2cd3_handler_preflights_nested_duplicate_map_before_decode' (97839) panicked at crates/
   assertion failed: matches!(response, DbResponse::Error { code, message } if code ==
   "invalid_request" && message.contains("decode cap"))
## shamir-server engine::db_handler::tests::budget::rowwise_response_budget_tests::concurrent_fixed_refusals_block_on_writer_reservations
thread 'engine::db_handler::tests::budget::rowwise_response_budget_tests::concurrent_fixed_refusals_block_on_writer_reservations' (97879) panicked at crates/server/shamir-server/src/engine/db_handler/
   both held writer charges plus a third upfront reservation must exceed the cap
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::db_handler::tests::cursor::cursor_byte_budget_tests::cursor_page_budget_blocks_until_release
thread 'engine::db_handler::tests::cursor::cursor_byte_budget_tests::cursor_page_budget_blocks_until_release' (97969) panicked at crates/server/shamir-server/src/engine/db_handler/tests/cursor/cursor_
   two in-flight large pages must reserve at least ~2x one page's bytes (used=27592, one=13893)
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::db_handler::tests::cursor::cursor_byte_budget_tests::cursor_page_guard_released_on_simulated_write_error_recovers_budget
thread 'engine::db_handler::tests::cursor::cursor_byte_budget_tests::cursor_page_guard_released_on_simulated_write_error_recovers_budget' (97979) panicked at crates/server/shamir-server/src/engine/db_
   assertion failed: budget.used() >= one_page
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::db_handler::tests::cursor::cursor_byte_budget_tests::cursor_page_too_large_is_rejected_and_reserves_no_budget
thread 'engine::db_handler::tests::cursor::cursor_byte_budget_tests::cursor_page_too_large_is_rejected_and_reserves_no_budget' (97989) panicked at crates/server/shamir-server/src/engine/db_handler/tes
   expected cursor_page_too_large, got CursorPage { cursor_id: CursorId(1), page: QueryResult { receipt: None, records: [Direct(Map({"id": Str("k000"), "pad": Str("xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::db_handler::tests::cursor::cursor_byte_budget_tests::fetch_next_shrinks_upfront_reservation_to_actual_page_size
thread 'engine::db_handler::tests::cursor::cursor_byte_budget_tests::fetch_next_shrinks_upfront_reservation_to_actual_page_size' (98006) panicked at crates/server/shamir-server/src/engine/db_handler/t
   budget.used() (594) must be roughly the actual page size (691)
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::db_handler::tests::cursor::cursor_byte_budget_tests::page_within_size_cap_is_accepted_and_still_acquires_budget
thread 'engine::db_handler::tests::cursor::cursor_byte_budget_tests::page_within_size_cap_is_accepted_and_still_acquires_budget' (98030) panicked at crates/server/shamir-server/src/engine/db_handler/t
   accepted page must reserve roughly one page's bytes (used=1418, one_page=1515)
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::db_handler::tests::misc::invalid_request_tests::control_unmutated_batch_decodes_and_reaches_db_layer
thread 'engine::db_handler::tests::misc::invalid_request_tests::control_unmutated_batch_decodes_and_reaches_db_layer' (99753) panicked at crates/server/shamir-server/src/engine/db_handler/tests/misc/i
   valid request round-trips to JSON value: Decode(Syntax("invalid type: integer `2`, expected a string key"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::db_handler::tests::misc::invalid_request_tests::handler_rejects_unknown_batch_key_as_invalid_request
thread 'engine::db_handler::tests::misc::invalid_request_tests::handler_rejects_unknown_batch_key_as_invalid_request' (99756) panicked at crates/server/shamir-server/src/engine/db_handler/tests/misc/i
   valid request round-trips to JSON value: Decode(Syntax("invalid type: integer `2`, expected a string key"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::db_handler::tests::misc::invalid_request_tests::named_body_is_refused_by_numeric_entrance
thread 'engine::db_handler::tests::misc::invalid_request_tests::named_body_is_refused_by_numeric_entrance' (99764) panicked at crates/server/shamir-server/src/engine/db_handler/tests/misc/invalid_requ
   valid request round-trips to JSON value: Decode(Syntax("invalid type: integer `2`, expected a string key"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::db_handler::tests::misc::invalid_request_tests::typo_durability_value_fails_decode_and_names_the_value
thread 'engine::db_handler::tests::misc::invalid_request_tests::typo_durability_value_fails_decode_and_names_the_value' (99791) panicked at crates/server/shamir-server/src/engine/db_handler/tests/misc
   valid request round-trips to JSON value: Decode(Syntax("invalid type: integer `2`, expected a string key"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::db_handler::tests::misc::invalid_request_tests::typo_isolation_value_fails_decode_and_names_the_value
thread 'engine::db_handler::tests::misc::invalid_request_tests::typo_isolation_value_fails_decode_and_names_the_value' (99794) panicked at crates/server/shamir-server/src/engine/db_handler/tests/misc/
   valid request round-trips to JSON value: Decode(Syntax("invalid type: integer `2`, expected a string key"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::db_handler::tests::misc::invalid_request_tests::unknown_batch_key_fails_decode_and_names_the_field
thread 'engine::db_handler::tests::misc::invalid_request_tests::unknown_batch_key_fails_decode_and_names_the_field' (99804) panicked at crates/server/shamir-server/src/engine/db_handler/tests/misc/inv
   valid request round-trips to JSON value: Decode(Syntax("invalid type: integer `2`, expected a string key"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::db_handler::tests::receipts::subscription_ack_tests::default_selector_numeric_request_emits_typed_grant_bytes
thread 'engine::db_handler::tests::receipts::subscription_ack_tests::default_selector_numeric_request_emits_typed_grant_bytes' (101673) panicked at crates/server/shamir-server/src/engine/db_handler/te
   the numeric ack is stashed once
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::subscriptions::tests::bridge::bridge_codec_pair_tests::concurrent_named_and_numeric_bridges_decode_records_and_keys
thread 'engine::subscriptions::tests::bridge::bridge_codec_pair_tests::concurrent_named_and_numeric_bridges_decode_records_and_keys' (106333) panicked at crates/server/shamir-server/src/engine/subscri
   called `Result::unwrap()` on an `Err` value: Decode(Syntax("invalid type: map, expected a string"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::subscriptions::tests::bridge::bridge_codec_pair_tests::concurrent_numeric_and_named_bridges_decode_keys_and_records_reverse_order
thread 'engine::subscriptions::tests::bridge::bridge_codec_pair_tests::concurrent_numeric_and_named_bridges_decode_keys_and_records_reverse_order' (106341) panicked at crates/server/shamir-server/src/
   called `Result::unwrap()` on an `Err` value: Decode(Syntax("invalid type: map, expected a string"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::subscriptions::tests::bridge::bridge_codec_reactive_tests::reactive_batch_failure_is_visible_and_per_codec
thread 'engine::subscriptions::tests::bridge::bridge_codec_reactive_tests::reactive_batch_failure_is_visible_and_per_codec' (106364) panicked at crates/server/shamir-server/src/engine/subscriptions/te
   called `Result::unwrap()` on an `Err` value: Decode(Syntax("invalid type: map, expected a string"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::subscriptions::tests::bridge::bridge_codec_reactive_tests::reactive_batch_success_payloads_stay_per_codec
thread 'engine::subscriptions::tests::bridge::bridge_codec_reactive_tests::reactive_batch_success_payloads_stay_per_codec' (106373) panicked at crates/server/shamir-server/src/engine/subscriptions/tes
   called `Result::unwrap()` on an `Err` value: Decode(Syntax("invalid type: map, expected a string"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::subscriptions::tests::bridge::bridge_ordering_tests::many_real_bridges_reuse_filters_and_resume_inclusively
thread 'engine::subscriptions::tests::bridge::bridge_ordering_tests::many_real_bridges_reuse_filters_and_resume_inclusively' (106393) panicked at crates/server/shamir-server/src/engine/subscriptions/t
   called `Result::unwrap()` on an `Err` value: Syntax("missing field `commit_version`")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::subscriptions::tests::bridge::bridge_ordering_tests::rejected_second_frame_does_not_advance_event_cursor
thread 'engine::subscriptions::tests::bridge::bridge_ordering_tests::rejected_second_frame_does_not_advance_event_cursor' (106403) panicked at crates/server/shamir-server/src/engine/subscriptions/test
   called `Result::unwrap()` on an `Err` value: Decode("invalid type: string \"push\", expected an unsigned MessagePack integer")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::subscriptions::tests::bridge::bridge_ordering_tests::snapshot_handoff_uses_pre_query_cut_and_preserves_ready_order
thread 'engine::subscriptions::tests::bridge::bridge_ordering_tests::snapshot_handoff_uses_pre_query_cut_and_preserves_ready_order' (106413) panicked at crates/server/shamir-server/src/engine/subscrip
   called `Result::unwrap()` on an `Err` value: Decode(Syntax("invalid type: map, expected a string"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::subscriptions::tests::bridge::bridge_ordering_tests::subscribers_with_distinct_cursors_are_isolated_from_rejected_sink
thread 'engine::subscriptions::tests::bridge::bridge_ordering_tests::subscribers_with_distinct_cursors_are_isolated_from_rejected_sink' (106422) panicked at crates/server/shamir-server/src/engine/subs
   called `Result::unwrap()` on an `Err` value: Decode("invalid type: string \"push\", expected an unsigned MessagePack integer")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::subscriptions::tests::bridge::bridge_snapshot_cut_tests::committed_after_s_is_journal_only
thread 'engine::subscriptions::tests::bridge::bridge_snapshot_cut_tests::committed_after_s_is_journal_only' (106434) panicked at crates/server/shamir-server/src/engine/subscriptions/tests/bridge/bridg
   called `Result::unwrap()` on an `Err` value: Decode(Syntax("invalid type: map, expected a string"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::subscriptions::tests::bridge::bridge_snapshot_cut_tests::committed_through_s_is_snapshot_only
thread 'engine::subscriptions::tests::bridge::bridge_snapshot_cut_tests::committed_through_s_is_snapshot_only' (106442) panicked at crates/server/shamir-server/src/engine/subscriptions/tests/bridge/br
   called `Result::unwrap()` on an `Err` value: Decode(Syntax("invalid type: map, expected a string"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::subscriptions::tests::bridge::bridge_snapshot_cut_tests::resume_precedes_snapshot_ready_and_live
thread 'engine::subscriptions::tests::bridge::bridge_snapshot_cut_tests::resume_precedes_snapshot_ready_and_live' (106456) panicked at crates/server/shamir-server/src/engine/subscriptions/tests/bridge
   called `Result::unwrap()` on an `Err` value: Decode(Syntax("invalid type: map, expected a string"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::subscriptions::tests::bridge::bridge_snapshot_cut_tests::snapshot_preserves_actor_filters_and_authorization
thread 'engine::subscriptions::tests::bridge::bridge_snapshot_cut_tests::snapshot_preserves_actor_filters_and_authorization' (106472) panicked at crates/server/shamir-server/src/engine/subscriptions/t
   called `Result::unwrap()` on an `Err` value: Decode(Syntax("invalid type: map, expected a string"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::subscriptions::tests::bridge::bridge_snapshot_cut_tests::two_targets_share_s
thread 'engine::subscriptions::tests::bridge::bridge_snapshot_cut_tests::two_targets_share_s' (106488) panicked at crates/server/shamir-server/src/engine/subscriptions/tests/bridge/bridge_snapshot_cut
   called `Result::unwrap()` on an `Err` value: Decode(Syntax("invalid type: map, expected a string"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::subscriptions::tests::flow::push_backpressure_tests::permanent_rejection_is_terminal_and_attempts_slow_consumer
thread 'engine::subscriptions::tests::flow::push_backpressure_tests::permanent_rejection_is_terminal_and_attempts_slow_consumer' (106655) panicked at crates/server/shamir-server/src/engine/subscriptio
   valid numeric push envelope: Decode("invalid type: string \"push\", expected an unsigned MessagePack integer")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::subscriptions::tests::flow::push_backpressure_tests::ready_and_both_gap_shapes_retry_without_consuming_rejected_seq
thread 'engine::subscriptions::tests::flow::push_backpressure_tests::ready_and_both_gap_shapes_retry_without_consuming_rejected_seq' (106656) panicked at crates/server/shamir-server/src/engine/subscri
   valid numeric push envelope: Decode("invalid type: string \"push\", expected an unsigned MessagePack integer")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::subscriptions::tests::flow::push_backpressure_tests::rejected_event_and_terminal_notification_do_not_advance_seq
thread 'engine::subscriptions::tests::flow::push_backpressure_tests::rejected_event_and_terminal_notification_do_not_advance_seq' (106661) panicked at crates/server/shamir-server/src/engine/subscripti
   valid numeric push envelope: Decode("invalid type: string \"push\", expected an unsigned MessagePack integer")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::subscriptions::tests::flow::push_backpressure_tests::second_change_rejection_stops_before_third_change
thread 'engine::subscriptions::tests::flow::push_backpressure_tests::second_change_rejection_stops_before_third_change' (106662) panicked at crates/server/shamir-server/src/engine/subscriptions/tests/
   valid numeric push envelope: Decode("invalid type: string \"push\", expected an unsigned MessagePack integer")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::subscriptions::tests::flow::push_backpressure_tests::transient_rejection_delivers_once_in_order_with_contiguous_seq
thread 'engine::subscriptions::tests::flow::push_backpressure_tests::transient_rejection_delivers_once_in_order_with_contiguous_seq' (106667) panicked at crates/server/shamir-server/src/engine/subscri
   valid numeric push envelope: Decode("invalid type: string \"push\", expected an unsigned MessagePack integer")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server engine::subscriptions::tests::quarantine::quarantine_termination_tests::live_bridge_terminates_on_quarantine_and_stops_delivery
thread 'engine::subscriptions::tests::quarantine::quarantine_termination_tests::live_bridge_terminates_on_quarantine_and_stops_delivery' (106739) panicked at crates/server/shamir-server/src/engine/sub
   called `Result::unwrap()` on an `Err` value: Syntax("invalid type: map, expected a string")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server tests::boot::bootstrap::bootstrap_rotation_changepw_tests::change_password_still_works_after_bootstrap_rotation
thread 'tests::boot::bootstrap::bootstrap_rotation_changepw_tests::change_password_still_works_after_bootstrap_rotation' (109086) panicked at crates/server/shamir-server/src/tests/boot/bootstrap/boots
   decode resp: Syntax("missing field `kind`")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server tests::engine::connection::ws::token_loop_tests::real_token_loop_handles_requests_limits_rate_and_cleans_up
thread 'tests::engine::connection::ws::token_loop_tests::real_token_loop_handles_requests_limits_rate_and_cleans_up' (110198) panicked at crates/server/shamir-server/src/tests/engine/connection/ws/tok
   decode ping reply: Encoding("response decode: wrong role")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server tests::engine::hostile_input::entry_dispatch::dispatch_fuzz_tests::deep_nested_where_value_decodes_within_stack_budget
thread '<unnamed>' (110285) panicked at crates/server/shamir-server/src/tests/engine/hostile_input/entry_dispatch/support.rs:172:5:
   assertion `left == right` failed: depth-1 producer request must contain exactly one array+null filter value
   left: 0
   right: 1
## shamir-server tests::engine::hostile_input::entry_dispatch::dispatch_fuzz_tests::request_above_encoded_depth_cap_refuses_typed_before_recursion
thread 'tests::engine::hostile_input::entry_dispatch::dispatch_fuzz_tests::request_above_encoded_depth_cap_refuses_typed_before_recursion' (110302) panicked at crates/server/shamir-server/src/tests/en
   assertion `left == right` failed: depth-1 producer request must contain exactly one array+null filter value
   left: 0
   right: 1
## shamir-server tests::engine::hostile_input::entry_dispatch::dispatch_fuzz_tests::request_at_encoded_depth_cap_traverses_gate_on_nominal_stack
thread '<unnamed>' (110310) panicked at crates/server/shamir-server/src/tests/engine/hostile_input/entry_dispatch/support.rs:172:5:
   assertion `left == right` failed: depth-1 producer request must contain exactly one array+null filter value
   left: 0
   right: 1
## shamir-server tests::engine::hostile_input::entry_dispatch::dispatch_fuzz_tests::truncated_under_cap_request_reaches_later_decoder_not_the_gate
thread 'tests::engine::hostile_input::entry_dispatch::dispatch_fuzz_tests::truncated_under_cap_request_reaches_later_decoder_not_the_gate' (110315) panicked at crates/server/shamir-server/src/tests/en
   assertion `left == right` failed: depth-1 producer request must contain exactly one array+null filter value
   left: 0
   right: 1
## shamir-server-security security::perimeter::http_rest::tests::entry_fuzz::codec_dispatch_tests::bodyless_ping_invalid_selector_is_status_only_bad_request
thread 'security::perimeter::http_rest::tests::entry_fuzz::codec_dispatch_tests::bodyless_ping_invalid_selector_is_status_only_bad_request' (122560) panicked at crates/server/shamir-server-security/sr
   assertion failed: outcome.body.is_empty()
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server-security security::perimeter::http_rest::tests::entry_fuzz::executor_fuzz_tests::numeric_request_above_encoded_depth_cap_refuses_typed_before_any_recursion
thread 'security::perimeter::http_rest::tests::entry_fuzz::executor_fuzz_tests::numeric_request_above_encoded_depth_cap_refuses_typed_before_any_recursion' (122665) panicked at crates/server/shamir-se
   assertion `left == right` failed: numeric at-cap fixture must measure exactly 256 containers from the body root
   left: Some(658)
   right: Some(256)
## shamir-server-security security::perimeter::http_rest::tests::entry_fuzz::executor_fuzz_tests::numeric_request_above_raw_walk_cap_is_refused_by_the_unified_depth_gate
thread 'security::perimeter::http_rest::tests::entry_fuzz::executor_fuzz_tests::numeric_request_above_raw_walk_cap_is_refused_by_the_unified_depth_gate' (122675) panicked at crates/server/shamir-serve
   assertion `left == right` failed: numeric at-cap fixture must measure exactly 256 containers from the body root
   left: Some(658)
   right: Some(256)
## shamir-server-security security::perimeter::http_rest::tests::entry_fuzz::executor_fuzz_tests::request_at_encoded_depth_cap_traverses_gate_on_nominal_stack
thread '<unnamed>' (122706) panicked at crates/server/shamir-server-security/src/security/perimeter/http_rest/tests/entry_fuzz/executor_fuzz_tests.rs:520:5:
   assertion `left == right` failed: numeric at-cap fixture must measure exactly 256 containers from the body root
   left: Some(658)
   right: Some(256)
## shamir-server-security security::perimeter::http_rest::tests::entry_fuzz::http_codec_tests::bodyless_ping_codec_status_and_body_matrix
thread 'security::perimeter::http_rest::tests::entry_fuzz::http_codec_tests::bodyless_ping_codec_status_and_body_matrix' (122717) panicked at crates/server/shamir-server-security/src/security/perimete
   assertion `left == right` failed
   left: [129, 164, 107, 105, 110, 100, 164, 112, 111, 110, 103]
   right: [0]
## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
