Lane CIFIX (numeric cutover candidate, CI loop): the full-tier CI of PR 711 (base: this worktree = candidate branch numeric-cutover-int-2210) failed the Ubuntu job `cargo test lib` with the tests listed at the end. The candidate wire is numeric-only: the session envelope is a positional array (request [0, sid bin, rid, req bin], response [1, rid, res bin], error [2, rid or nil, string], push [3, payload]; see crates/net/shamir-connect/src/common/messages/envelope.rs and its tests), DB bodies are numeric (wire_encode/wire_decode in shamir-query-types), service replies are typed records (TypedReply), subscription grants are the numeric SubscriptionResultValue tags. For EACH failure decide from the code whether the TEST is stale (fix it to the real contract, keeping the assertion's meaning: never weaken, delete, skip or #[ignore] a test) or PRODUCTION is wrong (fix production and say so in the report). You cannot run tests: trace by reading the production path and the test as the runner would; fix the whole class, not only the first line (other tests of the same helper fail the same way). Keep every file under 1000 lines and every folder at 7 entries (new files go into a subfolder module); never move or delete files (write the corrected file in place or a new one and name any old path to remove). rustfmt --edition 2021 every changed Rust file; python -I scripts/ci/check_layout.py. The orchestrator gates the crates you touch with clippy -D warnings --all-targets (shamir-e2e, shamir-server, shamir-connect, shamir-client, shamir-server-security): re-read every touched file as the compiler would (imports first, lost imports are the most frequent error). Budget 75 minutes. Report max 14 lines: for each test group stale-test or production-bug, files changed, exit codes of your checks, tests you could not resolve and why.

LANE-SPECIFIC FACTS AND FAILURES:
Crates shamir-sync (lib tests: sync::connection 17 and sync::replication 6), shamir-wasm-host (13: tests::runtime), shamir-query-builder (8) and TWO shamir-query-types tests: wire::tests::replicated::event_tests::replicated_event_numeric_variants_round_trip_and_named_maps_are_refused (the test asserts numeric[0]==0x91 and numeric[1]==0x87 but the real bytes start with 0x87: decide from the design (docs/dev-artifacts/design/field-id-wire.md and the event DTO wire/replicated/event.rs) what the bytes of a plain-serde struct ReplicatedEvent under wire_encode are, then fix the TEST and the vectors replicated-event-system-put / -admin-delete / -user-put in numeric_vectors.json (their hex fails to decode: InvalidIdentifier) so that they equal the real encoding; the 21 other query-types failures about a malformed serde attribute (helper registry scope strings and snapshot path pins of the replicated module) were already fixed by the orchestrator: do not touch the helper registry or wire-dictionary.json).

=== CI failures (crate, test, panic site, message; paths repo-relative) ===
## shamir-query-builder batch::tests::flow::when_tests::abort_on_skip_msgpack_matches_batch_request_serde
thread 'batch::tests::flow::when_tests::abort_on_skip_msgpack_matches_batch_request_serde' (52458) panicked at crates/query/shamir-query-builder/src/batch/tests/flow/when_tests.rs:442:5:
   assertion `left == right` failed
   left: [134, 0, 1, 2, 195, 7, 129, 167, 103, 117, 97, 114, 100, 101, 100, 132, 0, 129, 1, 130, 0, 165, 117, 115, 101, 114, 115, 1, 145, 129, 164, 110, 97, 109, 101, 165, 65, 108, 105, 99, 101, 1, 195, 3, 129, 23, 131, 0, 129, 2, 1, 1, 0, 2, 129, 2, 1, 4, 195, 8, 195, 10, 138, 0, 50, 1, 10, 2, 30, 3, 
   right: [134, 162, 105, 100, 1, 173, 116, 114, 97, 110, 115, 97, 99, 116, 105, 111, 110, 97, 108, 195, 167, 113, 117, 101, 114, 105, 101, 115, 129, 167, 103, 117, 97, 114, 100, 101, 100, 133, 171, 105, 110, 115, 101, 114, 116, 95, 105, 110, 116, 111, 165, 117, 115, 101, 114, 115, 166, 118, 97, 108, 1
## shamir-query-builder batch::tests::op::to_request_via_msgpack_tests::borrowed_msgpack_avoids_payload_clone_allocations
thread 'batch::tests::op::to_request_via_msgpack_tests::borrowed_msgpack_avoids_payload_clone_allocations' (52539) panicked at crates/query/shamir-query-builder/src/batch/tests/op/to_request_via_msgpa
   assertion `left == right` failed
   left: [134, 0, 192, 2, 194, 7, 129, 165, 108, 97, 114, 103, 101, 130, 0, 129, 1, 130, 0, 165, 105, 116, 101, 109, 115, 1, 145, 129, 167, 112, 97, 121, 108, 111, 97, 100, 198, 0, 4, 0, 0, 90, 90, 90, 90, 90, 90, 90, 90, 90, 90, 90, 90, 90, 90, 90, 90, 90, 90, 90, 90, 90, 90, 90, 90, 90, 90, 90, 90, 9
   right: [134, 162, 105, 100, 192, 173, 116, 114, 97, 110, 115, 97, 99, 116, 105, 111, 110, 97, 108, 194, 167, 113, 117, 101, 114, 105, 101, 115, 129, 165, 108, 97, 114, 103, 101, 131, 171, 105, 110, 115, 101, 114, 116, 95, 105, 110, 116, 111, 165, 105, 116, 101, 109, 115, 166, 118, 97, 108, 117, 101,
## shamir-query-builder batch::tests::op::to_request_via_msgpack_tests::to_msgpack_borrows_request_and_matches_owned_request_encoding
thread 'batch::tests::op::to_request_via_msgpack_tests::to_msgpack_borrows_request_and_matches_owned_request_encoding' (52552) panicked at crates/query/shamir-query-builder/src/batch/tests/op/to_reque
   assertion `left == right` failed
   left: [139, 0, 99, 1, 164, 114, 105, 99, 104, 2, 195, 3, 1, 4, 1, 5, 1, 6, 129, 1, 129, 0, 25, 7, 129, 161, 113, 130, 0, 129, 0, 130, 0, 165, 105, 116, 101, 109, 115, 1, 130, 0, 145, 0, 1, 194, 1, 195, 8, 195, 10, 138, 0, 50, 1, 10, 2, 30, 3, 206, 0, 160, 0, 0, 4, 4, 5, 205, 3, 232, 6, 205, 39, 16, 
   right: [139, 162, 105, 100, 99, 164, 110, 97, 109, 101, 164, 114, 105, 99, 104, 173, 116, 114, 97, 110, 115, 97, 99, 116, 105, 111, 110, 97, 108, 195, 169, 105, 115, 111, 108, 97, 116, 105, 111, 110, 172, 115, 101, 114, 105, 97, 108, 105, 122, 97, 98, 108, 101, 170, 100, 117, 114, 97, 98, 105, 108, 
## shamir-query-builder wire::tests::wire_tests::batch_msgpack_roundtrips
thread 'wire::tests::wire_tests::batch_msgpack_roundtrips' (54299) panicked at crates/query/shamir-query-builder/src/wire/tests/wire_tests.rs:91:62:
   called `Result::unwrap()` on an `Err` value: Syntax("invalid type: integer `0`, expected a string")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-query-builder wire::tests::wire_tests::batch_to_msgpack_roundtrips
thread 'wire::tests::wire_tests::batch_to_msgpack_roundtrips' (54303) panicked at crates/query/shamir-query-builder/src/wire/tests/wire_tests.rs:106:63:
   called `Result::unwrap()` on an `Err` value: Syntax("invalid type: integer `0`, expected a string")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-query-builder wire::tests::wire_tests::batch_to_msgpack_via_trait_roundtrips
thread 'wire::tests::wire_tests::batch_to_msgpack_via_trait_roundtrips' (54307) panicked at crates/query/shamir-query-builder/src/wire/tests/wire_tests.rs:118:63:
   called `Result::unwrap()` on an `Err` value: Syntax("invalid type: integer `0`, expected a string")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-query-builder wire::tests::wire_tests::multi_op_batch_msgpack_roundtrip
thread 'wire::tests::wire_tests::multi_op_batch_msgpack_roundtrip' (54315) panicked at crates/query/shamir-query-builder/src/wire/tests/wire_tests.rs:162:63:
   called `Result::unwrap()` on an `Err` value: Syntax("invalid type: integer `0`, expected a string")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-query-builder wire::tests::wire_tests::read_query_to_msgpack_roundtrips
thread 'wire::tests::wire_tests::read_query_to_msgpack_roundtrips' (54318) panicked at crates/query/shamir-query-builder/src/wire/tests/wire_tests.rs:146:86:
   called `Result::unwrap()` on an `Err` value: Syntax("invalid type: integer `0`, expected internally tagged enum SelectItem")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-query-types wire::tests::replicated::event_tests::replicated_event_numeric_variants_round_trip_and_named_maps_are_refused
thread 'wire::tests::replicated::event_tests::replicated_event_numeric_variants_round_trip_and_named_maps_are_refused' (67695) panicked at crates/query/shamir-query-types/src/wire/tests/replicated/eve
   assertion `left == right` failed
   left: 135
   right: 145
## shamir-query-types wire::tests::wire_dictionary::vectors::vector_tests::wire_dictionary_numeric_vectors
thread 'wire::tests::wire_dictionary::vectors::vector_tests::wire_dictionary_numeric_vectors' (68184) panicked at crates/query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/vector_tests.rs
   vector failures:
   `replicated-event-system-put`: roundtrip failed: decode failed: InvalidIdentifier
   `replicated-event-admin-delete`: roundtrip failed: decode failed: InvalidIdentifier
   `replicated-event-user-put`: roundtrip failed: decode failed: InvalidIdentifier
## shamir-sync sync::connection::token_ws::tests::codec_dispatch_tests::named_alias_cap_overflow_still_answers_invalid_request
thread 'sync::connection::token_ws::tests::codec_dispatch_tests::named_alias_cap_overflow_still_answers_invalid_request' (275222) panicked at crates/server/shamir-sync/src/sync/connection/token_ws/tes
   outer error envelope decodes: Syntax("invalid type: integer `5`, expected a string")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-sync sync::connection::token_ws::tests::codec_dispatch_tests::numeric_ping_body_00_is_answered_by_numeric_pong
thread 'sync::connection::token_ws::tests::codec_dispatch_tests::numeric_ping_body_00_is_answered_by_numeric_pong' (275237) panicked at crates/server/shamir-sync/src/sync/connection/token_ws/tests/cod
   outer success envelope decodes: Syntax("invalid type: integer `2`, expected byte array")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-sync sync::connection::token_ws::tests::codec_dispatch_tests::numeric_ping_is_answered_by_numeric_pong
thread 'sync::connection::token_ws::tests::codec_dispatch_tests::numeric_ping_is_answered_by_numeric_pong' (275251) panicked at crates/server/shamir-sync/src/sync/connection/token_ws/tests/codec_dispa
   outer success envelope decodes: Syntax("invalid type: integer `1`, expected byte array")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-sync sync::connection::token_ws::tests::codec_dispatch_tests::numeric_unknown_id_81_63_c0_and_empty_map_80_are_invalid_request_without_touch
thread 'sync::connection::token_ws::tests::codec_dispatch_tests::numeric_unknown_id_81_63_c0_and_empty_map_80_are_invalid_request_without_touch' (275265) panicked at crates/server/shamir-sync/src/sync
   outer error envelope decodes: Syntax("invalid type: integer `3`, expected a string")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-sync sync::connection::token_ws::tests::token_fixture::locator_controls::located_span_holds_marker_encoded_len_and_payload
thread 'sync::connection::token_ws::tests::token_fixture::locator_controls::located_span_holds_marker_encoded_len_and_payload' (275298) panicked at crates/server/shamir-sync/src/sync/connection/token_
   sid located
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-sync sync::connection::token_ws::tests::token_loop_hostile_tests::appended_trailing_byte_on_envelope_frame_is_refused_as_invalid_envelope
thread 'token-hostile-case' (275308) panicked at crates/server/shamir-sync/src/sync/connection/token_ws/tests/token_loop_hostile_tests.rs:427:29:
   reply does not decode: MessagePack decoding failed: data did not match any variant of untagged enum Reply; hex=000000149302C0B0696E76616C69645F656E76656C6F7065
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-sync sync::connection::token_ws::tests::token_loop_hostile_tests::control_ping_envelope_is_dispatched
thread 'sync::connection::token_ws::tests::token_loop_hostile_tests::control_ping_envelope_is_dispatched' (275323) panicked at crates/server/shamir-sync/src/sync/connection/token_ws/tests/token_loop_h
   reply does not decode: MessagePack decoding failed: data did not match any variant of untagged enum Reply; hex=00000009930107C404706F6E67
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-sync sync::connection::token_ws::tests::token_loop_hostile_tests::corpus_verdicts::refused_envelopes_have_asserted_verdicts
thread 'sync::connection::token_ws::tests::token_loop_hostile_tests::corpus_verdicts::refused_envelopes_have_asserted_verdicts' (275337) panicked at crates/server/shamir-sync/src/sync/connection/token
   producer envelope map header
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-sync sync::connection::token_ws::tests::token_loop_hostile_tests::corpus_verdicts::shallow_unknown_map_field_is_ignored_and_ping_dispatches
thread 'sync::connection::token_ws::tests::token_loop_hostile_tests::corpus_verdicts::shallow_unknown_map_field_is_ignored_and_ping_dispatches' (275353) panicked at crates/server/shamir-sync/src/sync/
   producer ping envelope map header
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-sync sync::connection::token_ws::tests::token_loop_hostile_tests::depth_cap_tests::inner_req_at_encoded_depth_cap_traverses_gate_on_nominal_stack
thread '<unnamed>' (275368) panicked at crates/server/shamir-sync/src/sync/connection/token_ws/tests/token_loop_hostile_tests.rs:427:29:
   reply does not decode: MessagePack decoding failed: data did not match any variant of untagged enum Reply; hex=00000009930107C404706F6E67
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-sync sync::connection::token_ws::tests::token_loop_hostile_tests::depth_cap_tests::inner_req_numeric_depth_cap_is_invalid_request_without_dispatch
thread 'token-hostile-case' (275383) panicked at crates/server/shamir-sync/src/sync/connection/token_ws/tests/token_loop_hostile_tests.rs:427:29:
   reply does not decode: MessagePack decoding failed: data did not match any variant of untagged enum Reply; hex=00000017930207B3726571756573745F64657074685F6C696D6974
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-sync sync::connection::token_ws::tests::token_loop_hostile_tests::inflate_bin_declared_len_req_control_matches_real_header
thread 'sync::connection::token_ws::tests::token_loop_hostile_tests::inflate_bin_declared_len_req_control_matches_real_header' (275406) panicked at crates/server/shamir-sync/src/sync/connection/token_
   req bin header not found in producer envelope
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-sync sync::connection::token_ws::tests::token_loop_hostile_tests::inflate_bin_declared_len_sid_control_matches_real_header
thread 'sync::connection::token_ws::tests::token_loop_hostile_tests::inflate_bin_declared_len_sid_control_matches_real_header' (275419) panicked at crates/server/shamir-sync/src/sync/connection/token_
   sid bin header not found in producer envelope
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-sync sync::connection::token_ws::tests::token_loop_hostile_tests::inner_req_trailing_byte_is_invalid_request_with_rid
thread 'token-hostile-case' (275434) panicked at crates/server/shamir-sync/src/sync/connection/token_ws/tests/token_loop_hostile_tests.rs:427:29:
   reply does not decode: MessagePack decoding failed: data did not match any variant of untagged enum Reply; hex=00000013930207AF696E76616C69645F72657175657374
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-sync sync::connection::token_ws::tests::token_loop_hostile_tests::invalid_envelope_payload_is_the_producer_error_reply
thread 'sync::connection::token_ws::tests::token_loop_hostile_tests::invalid_envelope_payload_is_the_producer_error_reply' (275449) panicked at crates/server/shamir-sync/src/sync/connection/token_ws/t
   producer ErrorReply bytes decode through the reply mirror: Syntax("invalid type: unit value, expected a string")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-sync sync::connection::token_ws::tests::token_loop_hostile_tests::replacement_matrix_typed_verdicts
thread 'token-hostile-case' (275465) panicked at crates/server/shamir-sync/src/sync/connection/token_ws/tests/token_loop_hostile_tests.rs:427:29:
   reply does not decode: MessagePack decoding failed: data did not match any variant of untagged enum Reply; hex=000000149302C0B0696E76616C69645F656E76656C6F7065
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-sync sync::connection::token_ws::tests::token_loop_hostile_tests::wrong_session_id_closes_without_dispatch
thread 'token-hostile-case' (275480) panicked at crates/server/shamir-sync/src/sync/connection/token_ws/tests/token_loop_hostile_tests.rs:427:29:
   reply does not decode: MessagePack decoding failed: data did not match any variant of untagged enum Reply; hex=00000009930107C404706F6E67
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-sync sync::replication::follower_loop::tests::hostile_input::pull_body_tests::deeply_nested_pull_body_is_refused
thread 'sync::replication::follower_loop::tests::hostile_input::pull_body_tests::deeply_nested_pull_body_is_refused' (276816) panicked at crates/server/shamir-sync/src/sync/replication/follower_loop/t
   assertion `left == right` failed: producer body must start with one numeric event
   left: 146
   right: 145
## shamir-sync sync::replication::follower_loop::tests::hostile_input::pull_body_tests::hostile_pull_bodies_never_advance_the_bookmark
thread 'sync::replication::follower_loop::tests::hostile_input::pull_body_tests::hostile_pull_bodies_never_advance_the_bookmark' (276835) panicked at crates/server/shamir-sync/src/sync/replication/fol
   assertion `left != right` failed: case replace_0x0004_with_0x00: mutated body decoded to unchanged seed events; input=928700a40061696e01010201038102cf498adf2966cd95ba04cf18f1700e8418ffe405918400a56974656d7301c41000001908468af82b0000000012ce8a3a020003c40b82c40101a26b30c401020006929201a269649202a17687
   left: [1, 2]
   right: [1, 2]
## shamir-sync sync::replication::tests::interner_collision_tests::separate_table_index_occupies_ids_but_named_select_converges
thread 'sync::replication::tests::interner_collision_tests::separate_table_index_occupies_ids_but_named_select_converges' (277545) panicked at crates/server/shamir-sync/src/sync/replication/tests/inte
   assertion `left == right` failed
   left: 0
   right: 1
## shamir-sync sync::replication::tests::recovery_gap::terminal_tests::initial_pipeline_trip_marks_terminal_then_resume_refused_at_admission
thread 'sync::replication::tests::recovery_gap::terminal_tests::initial_pipeline_trip_marks_terminal_then_resume_refused_at_admission' (277953) panicked at crates/server/shamir-sync/src/sync/replicati
   subscription never reached state reopen_required (last=Some("active"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-sync sync::replication::tests::supervisor_tests::core_tests::receipt_io_pause_retry_convergence
thread 'sync::replication::tests::supervisor_tests::core_tests::receipt_io_pause_retry_convergence' (278037) panicked at crates/server/shamir-sync/src/sync/replication/tests/supervisor_tests/core_test
   follower bookmark did not reach 1 (last=0)
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-sync sync::replication::tests::supervisor_tests::event_above_head_tests::event_above_head_marks_resync_required_and_stays_stopped
thread 'sync::replication::tests::supervisor_tests::event_above_head_tests::event_above_head_marks_resync_required_and_stays_stopped' (278076) panicked at crates/server/shamir-sync/src/sync/replicatio
   subscription never reached state resync_required (last=Some("active"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-wasm-host tests::runtime::lang::batch_tests::a_missing_alias_reads_as_null
thread 'tests::runtime::lang::batch_tests::a_missing_alias_reads_as_null' (339069) panicked at crates/wasm/shamir-wasm-host/src/tests/runtime/lang/batch_tests.rs:278:14:
   missing alias is null: Compute("shamir_call: compute error: guest codec: key")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-wasm-host tests::runtime::lang::batch_tests::batch_read_sends_the_exact_dto_and_projects_the_rows
thread 'tests::runtime::lang::batch_tests::batch_read_sends_the_exact_dto_and_projects_the_rows' (339080) panicked at crates/wasm/shamir-wasm-host/src/tests/runtime/lang/batch_tests.rs:193:14:
   read succeeds: Compute("shamir_call: compute error: guest codec: key")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-wasm-host tests::runtime::lang::batch_tests::batch_update_delete_match_native_builder_bytes_and_keep_order
thread 'tests::runtime::lang::batch_tests::batch_update_delete_match_native_builder_bytes_and_keep_order' (339086) panicked at crates/wasm/shamir-wasm-host/src/tests/runtime/lang/batch_tests.rs:170:10
   guest request decodes as strict numeric BatchRequest: InvalidIdentifier
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-wasm-host tests::runtime::lang::batch_tests::batch_with_id_insert_and_two_filters_encodes_every_shape
thread 'tests::runtime::lang::batch_tests::batch_with_id_insert_and_two_filters_encodes_every_shape' (339091) panicked at crates/wasm/shamir-wasm-host/src/tests/runtime/lang/batch_tests.rs:233:14:
   batch succeeds: Compute("shamir_call: compute error: guest codec: key")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-wasm-host tests::runtime::lang::batch_tests::queries_keep_the_insertion_order_of_the_builder_calls
thread 'tests::runtime::lang::batch_tests::queries_keep_the_insertion_order_of_the_builder_calls' (339105) panicked at crates/wasm/shamir-wasm-host/src/tests/runtime/lang/batch_tests.rs:350:10:
   batch succeeds: Compute("shamir_call: compute error: guest codec: key")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-wasm-host tests::runtime::lang::procedures::scalar_refs_tests::i32_reference_insert_matches_native_three_atom_and_when_bytes
thread 'tests::runtime::lang::procedures::scalar_refs_tests::i32_reference_insert_matches_native_three_atom_and_when_bytes' (339253) panicked at crates/wasm/shamir-wasm-host/src/tests/runtime/lang/pro
   procedure executes: Compute("shamir_call: compute error: guest codec: key")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-wasm-host tests::runtime::lang::procedures::scalar_refs_tests::insert_references_match_native_insert_and_when_bytes_under_production_compile
thread 'tests::runtime::lang::procedures::scalar_refs_tests::insert_references_match_native_insert_and_when_bytes_under_production_compile' (339262) panicked at crates/wasm/shamir-wasm-host/src/tests/
   procedure executes: Compute("shamir_call: compute error: guest codec: key")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-wasm-host tests::runtime::lang::procedures::scalar_refs_tests::read_references_match_native_query_and_when_bytes_under_production_compile
thread 'tests::runtime::lang::procedures::scalar_refs_tests::read_references_match_native_query_and_when_bytes_under_production_compile' (339263) panicked at crates/wasm/shamir-wasm-host/src/tests/run
   procedure executes: Compute("shamir_call: compute error: guest codec: key")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-wasm-host tests::runtime::lang::procedures::scalar_refs_tests::string_reference_insert_matches_native_single_atom_when_bytes
thread 'tests::runtime::lang::procedures::scalar_refs_tests::string_reference_insert_matches_native_single_atom_when_bytes' (339270) panicked at crates/wasm/shamir-wasm-host/src/tests/runtime/lang/pro
   procedure executes: Compute("shamir_call: compute error: guest codec: key")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-wasm-host tests::runtime::lang::procedures::tx_batch_tests::malformed_transaction_and_invalid_reason_shapes_are_kind_three
thread 'tests::runtime::lang::procedures::tx_batch_tests::malformed_transaction_and_invalid_reason_shapes_are_kind_three' (339276) panicked at crates/wasm/shamir-wasm-host/src/tests/runtime/lang/proce
   expected the existing kind-3 `arg` decode error, got compute error: shamir_call: compute error: guest codec: key
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-wasm-host tests::runtime::lang::procedures::tx_batch_tests::nontransactional_execute_in_tx_using_module_accepts_missing_transaction
thread 'tests::runtime::lang::procedures::tx_batch_tests::nontransactional_execute_in_tx_using_module_accepts_missing_transaction' (339278) panicked at crates/wasm/shamir-wasm-host/src/tests/runtime/l
   non-transactional call accepts response without transaction metadata: Compute("shamir_call: compute error: guest codec: key")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-wasm-host tests::runtime::lang::procedures::tx_batch_tests::transaction_response_table_maps_commits_and_aborts_without_reason_leakage
thread 'tests::runtime::lang::procedures::tx_batch_tests::transaction_response_table_maps_commits_and_aborts_without_reason_leakage' (339287) panicked at crates/wasm/shamir-wasm-host/src/tests/runtime
   committed without reason must continue: compute error: shamir_call: compute error: guest codec: key
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-wasm-host tests::runtime::lang::procedures::tx_batch_tests::transactional_reference_read_and_insert_match_native_builder_bytes
thread 'tests::runtime::lang::procedures::tx_batch_tests::transactional_reference_read_and_insert_match_native_builder_bytes' (339288) panicked at crates/wasm/shamir-wasm-host/src/tests/runtime/lang/p
   committed transactional reference plan succeeds: Compute("shamir_call: compute error: guest codec: key")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
