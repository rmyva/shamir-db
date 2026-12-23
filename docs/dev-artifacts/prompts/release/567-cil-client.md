Lane CIFIX (numeric cutover candidate, CI loop): the full-tier CI of PR 711 (base: this worktree = candidate branch numeric-cutover-int-2210) failed the Ubuntu job `cargo test lib` with the tests listed at the end. The candidate wire is numeric-only: the session envelope is a positional array (request [0, sid bin, rid, req bin], response [1, rid, res bin], error [2, rid or nil, string], push [3, payload]; see crates/net/shamir-connect/src/common/messages/envelope.rs and its tests), DB bodies are numeric (wire_encode/wire_decode in shamir-query-types), service replies are typed records (TypedReply), subscription grants are the numeric SubscriptionResultValue tags. For EACH failure decide from the code whether the TEST is stale (fix it to the real contract, keeping the assertion's meaning: never weaken, delete, skip or #[ignore] a test) or PRODUCTION is wrong (fix production and say so in the report). You cannot run tests: trace by reading the production path and the test as the runner would; fix the whole class, not only the first line (other tests of the same helper fail the same way). Keep every file under 1000 lines and every folder at 7 entries (new files go into a subfolder module); never move or delete files (write the corrected file in place or a new one and name any old path to remove). rustfmt --edition 2021 every changed Rust file; python -I scripts/ci/check_layout.py. The orchestrator gates the crates you touch with clippy -D warnings --all-targets (shamir-e2e, shamir-server, shamir-connect, shamir-client, shamir-server-security): re-read every touched file as the compiler would (imports first, lost imports are the most frequent error). Budget 75 minutes. Report max 14 lines: for each test group stale-test or production-bug, files changed, exit codes of your checks, tests you could not resolve and why.

LANE-SPECIFIC FACTS AND FAILURES:
Crate shamir-client (lib tests, 57 failures): after the R8a migration of the lib fixtures these tests ran for the first time in CI. Group the failures by shared helper (envelope/reply builders in crates/client/shamir-client/src/tests, the mux tests under client/session, the api tests, schema_migration fixtures (a sibling lane CIFIX-mig also edits crates/client/shamir-client/src/tests/visibility/schema_migration/* and receipts/schema_migration/status.rs: do NOT touch those two areas), logical_export, visibility, interner) and fix each group once. The wire facts: positional session envelope (request [0,sid bin,rid,req bin], response [1,rid,res bin], error [2,rid or nil,string], push [3,payload]); the Rust request writer RequestEnvelopeRef was just fixed to write the session id as bin.

=== CI failures (crate, test, panic site, message; paths repo-relative) ===
## shamir-client client::api::hostile_peer::export::missing_required_field_is_exact_static_decode_refusal
thread 'client::api::hostile_peer::export::missing_required_field_is_exact_static_decode_refusal' (3201) panicked at crates/client/shamir-client/src/client/api/hostile_peer/export.rs:268:13:
   assertion `left == right` failed
   left: "export_status numeric payload is not a typed receipt record"
   right: "export_status payload decode failed"
## shamir-client client::api::hostile_peer::export::non_map_direct_record_is_exact_static_refusal
thread 'client::api::hostile_peer::export::non_map_direct_record_is_exact_static_refusal' (3209) panicked at crates/client/shamir-client/src/client/api/hostile_peer/export.rs:231:13:
   assertion `left == right` failed
   left: "export_status numeric payload is not a typed receipt record"
   right: "export_status payload is not a direct map record"
## shamir-client client::api::hostile_peer::export::wrong_shaped_map_is_exact_static_decode_refusal
thread 'client::api::hostile_peer::export::wrong_shaped_map_is_exact_static_decode_refusal' (3227) panicked at crates/client/shamir-client/src/client/api/hostile_peer/export.rs:250:13:
   assertion `left == right` failed
   left: "export_status numeric payload is not a typed receipt record"
   right: "export_status payload decode failed"
## shamir-client client::api::hostile_peer::schema_migration::accepted_head_control_decodes_exactly_at_caller
thread 'client::api::hostile_peer::schema_migration::accepted_head_control_decodes_exactly_at_caller' (3228) panicked at crates/client/shamir-client/src/client/api/hostile_peer/schema_migration.rs:81:
   a server-faithful head must decode: Client(Protocol("status numeric payload is not the expected typed reply record"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client client::api::hostile_peer::schema_migration::dropped_checksum_entry_decodes_as_none_checksum_at_caller
thread 'client::api::hostile_peer::schema_migration::dropped_checksum_entry_decodes_as_none_checksum_at_caller' (3231) panicked at crates/client/shamir-client/src/client/api/hostile_peer/schema_migrat
   the checksum is optional: Client(Protocol("status numeric payload is not the expected typed reply record"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client client::api::hostile_peer::schema_migration::in_flight_reason_surfaces_at_the_caller
thread 'client::api::hostile_peer::schema_migration::in_flight_reason_surfaces_at_the_caller' (3237) panicked at crates/client/shamir-client/src/client/api/hostile_peer/schema_migration.rs:109:10:
   in-doubt status decodes: Client(Protocol("status numeric payload is not the expected typed reply record"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client client::api::hostile_peer::schema_migration::non_direct_record_is_typed_refusal
thread 'client::api::hostile_peer::schema_migration::non_direct_record_is_typed_refusal' (3245) panicked at crates/client/shamir-client/src/client/api/hostile_peer/schema_migration.rs:118:13:
   case=non_direct refusal must carry the local alias, got: status numeric payload is not the expected typed reply record
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client client::api::hostile_peer::schema_migration::non_map_direct_record_is_typed_refusal
thread 'client::api::hostile_peer::schema_migration::non_map_direct_record_is_typed_refusal' (3246) panicked at crates/client/shamir-client/src/client/api/hostile_peer/schema_migration.rs:118:13:
   case=non_map refusal must carry the local alias, got: status numeric payload is not the expected typed reply record
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client client::api::hostile_peer::schema_migration::wrong_typed_shape_is_typed_refusal_and_repeatable
thread 'client::api::hostile_peer::schema_migration::wrong_typed_shape_is_typed_refusal_and_repeatable' (3252) panicked at crates/client/shamir-client/src/client/api/hostile_peer/schema_migration.rs:1
   case=wrong_shape refusal must carry the local alias, got: status numeric payload is not the expected typed reply record
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client client::session::mux::reader::push_tests::routing_width_ids_survive
thread 'client::session::mux::reader::push_tests::routing_width_ids_survive' (7965) panicked at crates/client/shamir-client/src/client/session/mux/reader/push_tests.rs:23:9:
   case=routing-width input=83000301cf002000000000000102cfffffffffffffffff refused (red finding)
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client client::session::mux::reader::push_tests::section2_outer_vectors_decode_exactly
thread 'client::session::mux::reader::push_tests::section2_outer_vectors_decode_exactly' (7996) panicked at crates/client/shamir-client/src/client/session/mux/reader/push_tests.rs:23:9:
   case=event-with-bin input=8400000101020203c403010203 refused (red finding)
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client client::session::mux::reader::push_tests::wider_kind_marker_is_accepted
thread 'client::session::mux::reader::push_tests::wider_kind_marker_is_accepted' (8018) panicked at crates/client/shamir-client/src/client/session/mux/reader/push_tests.rs:23:9:
   case=wider-kind-marker input=83cc000301010202 refused (red finding)
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client client::session::mux::reader::stream_tests::early_cap_drop_new_preserves_fifo_prefix
thread 'client::session::mux::reader::stream_tests::early_cap_drop_new_preserves_fifo_prefix' (8021) panicked at crates/client/shamir-client/src/client/session/mux/reader/stream_tests.rs:259:13:
   write_frame: io: broken pipe after 128 written frames (frame=840000010502cd008003c40180); reader task finished=true; reader terminal cause: Protocol("invalid response envelope")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client client::session::mux::reader::stream_tests::equal_seq_gap_then_closed_both_delivered
thread 'client::session::mux::reader::stream_tests::equal_seq_gap_then_closed_both_delivered' (8026) panicked at crates/client/shamir-client/src/client/session/mux/reader/stream_tests.rs:152:6:
   no lost gap: Elapsed(())
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client client::session::mux::reader::stream_tests::malformed_data_frame_closes_and_preserves_earlier_frames
thread 'client::session::mux::reader::stream_tests::malformed_data_frame_closes_and_preserves_earlier_frames' (8030) panicked at crates/client/shamir-client/src/client/session/mux/reader/stream_tests.
   earlier event survives
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client client::session::mux::reader::stream_tests::terminal_without_closed_drains_with_cause
thread 'client::session::mux::reader::stream_tests::terminal_without_closed_drains_with_cause' (8035) panicked at crates/client/shamir-client/src/client/session/mux/reader/stream_tests.rs:177:34:
   slow consumer delivered
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client client::session::mux::reader::stream_tests::two_subs_pending_rid_and_pre_ack_pushes
thread 'client::session::mux::reader::stream_tests::two_subs_pending_rid_and_pre_ack_pushes' (8038) panicked at crates/client/shamir-client/src/client/session/mux/reader/stream_tests.rs:121:6:
   no hang: Elapsed(())
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client client::session::token::tests::client_tests::connect_once_ping_rejects_typed_non_pong_on_200
thread 'client::session::token::tests::client_tests::connect_once_ping_rejects_typed_non_pong_on_200' (8056) panicked at crates/client/shamir-client/src/client/session/token/tests/client_tests.rs:176:
   default SDK ping accepts HTTP 200: Protocol("expected Pong response")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client client::session::token::tests::client_tests::ping_get_carries_the_selector_only_for_numeric_clients
thread 'client::session::token::tests::client_tests::ping_get_carries_the_selector_only_for_numeric_clients' (8065) panicked at crates/client/shamir-client/src/client/session/token/tests/client_tests.
   named client sends no selector on the bodyless GET
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client client::session::token::tests::ws_raw_tests::admin_requests_refused_before_encoding_under_both_codecs
thread 'client::session::token::tests::ws_raw_tests::admin_requests_refused_before_encoding_under_both_codecs' (8108) panicked at crates/client/shamir-client/src/client/session/token/tests/ws_raw_test
   assertion `left == right` failed: codec Named
   left: [129, 162, 111, 112]
   right: [163, 114, 105, 100]
## shamir-client client::session::token::tests::ws_raw_tests::named_batch_frame_bytes_pin
thread 'client::session::token::tests::ws_raw_tests::named_batch_frame_bytes_pin' (8131) panicked at crates/client/shamir-client/src/client/session/token/tests/ws_raw_tests.rs:467:5:
   assertion `left == right` failed
   left: [148, 0, 196, 32, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 197, 1, 111, 132, 162, 111, 112, 167, 101, 120, 101, 99, 117, 116, 101, 173, 113, 117, 101, 114, 121, 95, 118, 101, 114, 115, 105, 111, 110, 0, 162, 100, 98, 162, 100, 98, 165, 
   right: [131, 163, 115, 105, 100, 196, 32, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 163, 114, 105, 100, 1, 163, 114, 101, 113, 197, 1, 111, 132, 162, 111, 112, 167, 101, 120, 101, 99, 117, 116, 101, 173, 113, 117, 101, 114, 121, 95, 118, 101, 114
## shamir-client client::session::token::tests::ws_raw_tests::named_ping_ws_message_bytes_are_exact
thread 'client::session::token::tests::ws_raw_tests::named_ping_ws_message_bytes_are_exact' (8135) panicked at crates/client/shamir-client/src/client/session/token/tests/ws_raw_tests.rs:345:5:
   assertion `left == right` failed
   left: 48
   right: 59
## shamir-client client::session::token::tests::ws_raw_tests::numeric_ping_ws_message_bytes_are_exact
thread 'client::session::token::tests::ws_raw_tests::numeric_ping_ws_message_bytes_are_exact' (8140) panicked at crates/client/shamir-client/src/client/session/token/tests/ws_raw_tests.rs:367:5:
   assertion `left == right` failed
   left: 40
   right: 51
## shamir-client client::session::token::tests::ws_raw_tests::reply_bodies_decode_under_both_session_codecs
thread 'client::session::token::tests::ws_raw_tests::reply_bodies_decode_under_both_session_codecs' (8156) panicked at crates/client/shamir-client/src/client/session/token/tests/ws_raw_tests.rs:506:14
   decodes: ConnectionClosed(Protocol("invalid response envelope"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::auth::encode_helpers_tests::rv_client_79910ba5_preframed_scratch_bytes_match_to_msgpack_layout
thread 'tests::auth::encode_helpers_tests::rv_client_79910ba5_preframed_scratch_bytes_match_to_msgpack_layout' (8884) panicked at crates/client/shamir-client/src/tests/auth/encode_helpers_tests.rs:65:
   assertion `left == right` failed
   left: [0, 0, 0, 71, 131, 163, 115, 105, 100, 196, 32, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 163, 114, 105, 100, 7, 163, 114, 101, 113, 196, 21, 104, 101, 108, 108, 111, 45, 112, 114, 101, 102, 114, 97, 109, 101
   right: [0, 0, 0, 60, 148, 0, 196, 32, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 66, 7, 196, 21, 104, 101, 108, 108, 111, 45, 112, 114, 101, 102, 114, 97, 109, 101, 100, 45, 102, 114, 97, 109, 101]
## shamir-client tests::auth::wire_codec_tests::reply_entry_refuses_named_pong
thread 'tests::auth::wire_codec_tests::reply_entry_refuses_named_pong' (8927) panicked at crates/client/shamir-client/src/tests/auth/wire_codec_tests.rs:75:5:
   assertion failed: decode_db_response(&bytes).is_err()
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::client::demux_tests::push_frame_bounded_channel_drops_on_full
thread 'tests::client::demux_tests::push_frame_bounded_channel_drops_on_full' (8971) panicked at crates/client/shamir-client/src/tests/client/demux_tests.rs:570:5:
   bounded channel should admit ~cap entries, got 0 (cap=4)
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::client::demux_tests::push_frame_for_unknown_sub_is_buffered
thread 'tests::client::demux_tests::push_frame_for_unknown_sub_is_buffered' (8975) panicked at crates/client/shamir-client/src/tests/client/demux_tests.rs:512:35:
   called `Result::unwrap()` on an `Err` value: ConnectionClosed(Protocol("invalid response envelope"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::client::demux_tests::rv_client_d5b9f8a3_early_buffer_aggregate_bound
thread 'tests::client::demux_tests::rv_client_d5b9f8a3_early_buffer_aggregate_bound' (8993) panicked at crates/client/shamir-client/src/tests/client/demux_tests.rs:103:39:
   write_frame: Io(Kind(BrokenPipe))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::client::lifecycle_tests::rv_client_2d08f353_successful_subscription_flushes_early_push_variant
thread 'tests::client::lifecycle_tests::rv_client_2d08f353_successful_subscription_flushes_early_push_variant' (9020) panicked at crates/client/shamir-client/src/tests/client/lifecycle_tests.rs:53:43:
   write frame: Io(Kind(BrokenPipe))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::client::lifecycle_tests::rv_client_93c26ebf_eof_closes_subs_and_requests
thread 'tests::client::lifecycle_tests::rv_client_93c26ebf_eof_closes_subs_and_requests' (9025) panicked at crates/client/shamir-client/src/tests/client/lifecycle_tests.rs:165:5:
   expected ConnectionClosed(peer eof), got ConnectionClosed(Protocol("invalid response envelope"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::client::lifecycle_tests::rv_client_b80c0d09_real_early_budget_reuse_and_shutdown_count
thread 'tests::client::lifecycle_tests::rv_client_b80c0d09_real_early_budget_reuse_and_shutdown_count' (9055) panicked at crates/client/shamir-client/src/tests/client/lifecycle_tests.rs:46:43:
   write push: Io(Kind(BrokenPipe))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::client::lifecycle_tests::rv_client_e16a04e5_roundtrip_serialize_uses_borrowed_request_bytes
thread 'tests::client::lifecycle_tests::rv_client_e16a04e5_roundtrip_serialize_uses_borrowed_request_bytes' (9081) panicked at crates/client/shamir-client/src/tests/client/lifecycle_tests.rs:745:5:
   assertion failed: serializer.contains("encode_named_into")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::client::lifecycle_tests::rv_client_e38be183_early_buffer_then_eof_subscribe
thread 'tests::client::lifecycle_tests::rv_client_e38be183_early_buffer_then_eof_subscribe' (9087) panicked at crates/client/shamir-client/src/tests/client/lifecycle_tests.rs:521:5:
   assertion `left == right` failed
   left: Some(Protocol("invalid response envelope"))
   right: Some(PeerEof)
## shamir-client tests::client::lifecycle_tests::rv_client_e38be183_handle_outlives_client
thread 'tests::client::lifecycle_tests::rv_client_e38be183_handle_outlives_client' (9092) panicked at crates/client/shamir-client/src/tests/client/lifecycle_tests.rs:453:40:
   pong: ConnectionClosed(Protocol("invalid response envelope"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::client::lifecycle_tests::rv_client_e38be183_push_full_channel_then_eof
thread 'tests::client::lifecycle_tests::rv_client_e38be183_push_full_channel_then_eof' (9097) panicked at crates/client/shamir-client/src/tests/client/lifecycle_tests.rs:46:43:
   write push: Io(Kind(BrokenPipe))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::interner::marker_retention_tests::rv_client_29a4c8b6_cond_marker_in_list_stays_in_values
thread 'tests::interner::marker_retention_tests::rv_client_29a4c8b6_cond_marker_in_list_stays_in_values' (9234) panicked at crates/client/shamir-client/src/tests/interner/marker_retention_tests.rs:284
   assertion `left == right` failed: $cond row must remain on values
   left: [Map({"sku": Int(1), "flags": List([Map({"$cond": Map({"if": Map({"op": Str("eq"), "field": List([Str("sku")]), "value": Int(1)}), "then": Int(1), "else": Int(0)})})])})]
   right: [Map({"sku": Int(1), "flags": List([Map({"$cond": Map({"if": Map({"op": Str("eq"), "field": Str("sku"), "value": Int(1)}), "then": Int(1), "else": Int(0)})})])})]
## shamir-client tests::logical_export::decode_tests::cancel_sends_typed_op_and_decodes_receipt
thread 'tests::logical_export::decode_tests::cancel_sends_typed_op_and_decodes_receipt' (9260) panicked at crates/client/shamir-client/src/tests/visibility/logical_export/decode_tests.rs:556:10:
   cancel receipt decodes: Protocol("cancel_export numeric payload is not a typed receipt record")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::logical_export::decode_tests::dropped_start_response_future_resolves_via_same_session_status
thread 'tests::logical_export::decode_tests::dropped_start_response_future_resolves_via_same_session_status' (9264) panicked at crates/client/shamir-client/src/tests/visibility/logical_export/decode_t
   status resolves the uncertain start: Protocol("export_status numeric payload is not a typed receipt record")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::logical_export::decode_tests::named_export_still_accepts_legacy_direct_receipt_map
thread 'tests::logical_export::decode_tests::named_export_still_accepts_legacy_direct_receipt_map' (9272) panicked at crates/client/shamir-client/src/tests/visibility/logical_export/decode_tests.rs:60
   named map remains valid: Protocol("export_status numeric payload is not a typed receipt record")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::logical_export::decode_tests::start_export_sends_typed_op_and_decodes_receipt
thread 'tests::logical_export::decode_tests::start_export_sends_typed_op_and_decodes_receipt' (9279) panicked at crates/client/shamir-client/src/tests/visibility/logical_export/decode_tests.rs:127:10:
   start receipt decodes: Protocol("start_export numeric payload is not a typed receipt record")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::logical_export::decode_tests::status_decodes_phase_counters_and_failure_strings
thread 'tests::logical_export::decode_tests::status_decodes_phase_counters_and_failure_strings' (9282) panicked at crates/client/shamir-client/src/tests/visibility/logical_export/decode_tests.rs:205:1
   status receipt decodes: Protocol("export_status numeric payload is not a typed receipt record")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::logical_export::decode_tests::unknown_receipt_field_fails_closed_without_echo
thread 'tests::logical_export::decode_tests::unknown_receipt_field_fails_closed_without_echo' (9288) panicked at crates/client/shamir-client/src/tests/visibility/logical_export/decode_tests.rs:386:5:
   static failure, no peer data echoed: export_status numeric payload is not a typed receipt record
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::schema_migration::lost_apply_tests::rust_migration_lost_apply_resolves_ready_to_apply_from_absence
thread 'tests::schema_migration::lost_apply_tests::rust_migration_lost_apply_resolves_ready_to_apply_from_absence' (9401) panicked at crates/client/shamir-client/src/tests/visibility/schema_migration/
   typed unknown outcome, got Client(Protocol("status numeric payload is not the expected typed reply record"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::schema_migration::lost_apply_tests::rust_migration_lost_apply_response_queries_status_without_replay
thread 'tests::schema_migration::lost_apply_tests::rust_migration_lost_apply_response_queries_status_without_replay' (9405) panicked at crates/client/shamir-client/src/tests/visibility/schema_migratio
   typed unknown-outcome error, got Client(Protocol("status numeric payload is not the expected typed reply record"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::schema_migration::lost_apply_tests::rust_migration_resolver_reports_in_doubt_with_reason_for_matching_in_flight
thread 'tests::schema_migration::lost_apply_tests::rust_migration_resolver_reports_in_doubt_with_reason_for_matching_in_flight' (9409) panicked at crates/client/shamir-client/src/tests/visibility/sche
   typed unknown outcome, got Client(Protocol("status numeric payload is not the expected typed reply record"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::schema_migration::refusal_tests::rust_migration_changed_checksum_or_gap_fails_before_apply
thread 'tests::schema_migration::refusal_tests::rust_migration_changed_checksum_or_gap_fails_before_apply' (9411) panicked at crates/client/shamir-client/src/tests/visibility/schema_migration/refusal_
   typed drift refusal, got Client(Protocol("status numeric payload is not the expected typed reply record"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::schema_migration::refusal_tests::rust_migration_gapped_applied_list_is_a_typed_shape_refusal
thread 'tests::schema_migration::refusal_tests::rust_migration_gapped_applied_list_is_a_typed_shape_refusal' (9417) panicked at crates/client/shamir-client/src/tests/visibility/schema_migration/refusa
   status succeeds: Client(Protocol("status numeric payload is not the expected typed reply record"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::schema_migration::refusal_tests::rust_migration_prefix_drift_below_matching_head_refuses_with_zero_apply_frames
thread 'tests::schema_migration::refusal_tests::rust_migration_prefix_drift_below_matching_head_refuses_with_zero_apply_frames' (9423) panicked at crates/client/shamir-client/src/tests/visibility/sche
   status succeeds: Client(Protocol("status numeric payload is not the expected typed reply record"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::schema_migration::refusal_tests::rust_migration_result_too_large_after_apply_is_unknown_outcome_without_replay
thread 'tests::schema_migration::refusal_tests::rust_migration_result_too_large_after_apply_is_unknown_outcome_without_replay' (9426) panicked at crates/client/shamir-client/src/tests/visibility/schem
   typed unknown outcome, got Client(Protocol("status numeric payload is not the expected typed reply record"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::schema_migration::refusal_tests::rust_migration_status_reports_head_drift_and_in_flight_evidence
thread 'tests::schema_migration::refusal_tests::rust_migration_status_reports_head_drift_and_in_flight_evidence' (9429) panicked at crates/client/shamir-client/src/tests/visibility/schema_migration/re
   status succeeds: Client(Protocol("status numeric payload is not the expected typed reply record"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::schema_migration::wire_ops_tests::rust_migration_fresh_apply_pins_reported_fence_generation_and_last_entry_predecessor
thread 'tests::schema_migration::wire_ops_tests::rust_migration_fresh_apply_pins_reported_fence_generation_and_last_entry_predecessor' (9456) panicked at crates/client/shamir-client/src/tests/visibili
   the fresh apply succeeds: Client(Protocol("status numeric payload is not the expected typed reply record"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::schema_migration::wire_ops_tests::rust_migration_multi_entry_verified_status_reports_exact_entries_and_generation
thread 'tests::schema_migration::wire_ops_tests::rust_migration_multi_entry_verified_status_reports_exact_entries_and_generation' (9459) panicked at crates/client/shamir-client/src/tests/visibility/sc
   status succeeds: Client(Protocol("status numeric payload is not the expected typed reply record"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::schema_migration::wire_ops_tests::rust_migration_old_populated_head_without_new_fields_refuses_unsupported_server
thread 'tests::schema_migration::wire_ops_tests::rust_migration_old_populated_head_without_new_fields_refuses_unsupported_server' (9462) panicked at crates/client/shamir-client/src/tests/visibility/sc
   typed unsupported-server refusal, got Client(Protocol("status numeric payload is not the expected typed reply record"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::schema_migration::wire_ops_tests::rust_migration_resume_from_in_doubt_status_sends_one_matching_apply
thread 'tests::schema_migration::wire_ops_tests::rust_migration_resume_from_in_doubt_status_sends_one_matching_apply' (9465) panicked at crates/client/shamir-client/src/tests/visibility/schema_migrati
   the resume apply succeeds: Client(Protocol("status numeric payload is not the expected typed reply record"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::schema_migration::wire_ops_tests::rust_migration_status_plan_apply_send_typed_admin_operations
thread 'tests::schema_migration::wire_ops_tests::rust_migration_status_plan_apply_send_typed_admin_operations' (9468) panicked at crates/client/shamir-client/src/tests/visibility/schema_migration/wire
   status succeeds: Client(Protocol("status numeric payload is not the expected typed reply record"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-client tests::visibility::wire_tests::bounded_zero_and_u64_positions_roundtrip
thread 'tests::visibility::wire_tests::bounded_zero_and_u64_positions_roundtrip' (9507) panicked at crates/client/shamir-client/src/tests/visibility/wire_tests.rs:23:64:
   called `Result::unwrap()` on an `Err` value: Syntax("missing field `op`")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
