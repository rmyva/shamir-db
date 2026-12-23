Lane of the field-id wire program on the fork-only integration branch numeric-fk-int-2210 (numeric FieldId/OpSlot/ScopeTable wire; oracle docs docs/dev-artifacts/design/field-id-wire.md, field-id-dictionary-delivery.md; read the sections your task names). THIS worktree is based on the integration head, which compiles and passes fmt and clippy -D warnings --all-targets on Windows and Linux. EVIDENCE: the first full-tier GitHub CI run of this branch: lib tests 442 of 13409 failed and integration 294 of 1698 failed on Linux (Windows has the same classes). The classes below are cut from that log. You cannot execute anything (builds, tests, cargo, npm, tsc, vitest are banned for you): you work from source, the design and the excerpts; the orchestrator runs the gates and may run narrow tests. OWNER DECISIONS (binding): backward compatibility may be broken freely; the Rust numeric codec and DTOs under crates/query/shamir-query-types are authoritative; adapt implementation AND tests; decide per class whether the TEST is stale (named-surface assumption, fixture, missing scope/dictionary, old error name) or the PRODUCTION code is wrong, and say which in the report; never weaken an assertion; never delete a test to get green (a test of retired behaviour is rewritten to assert the NEW behaviour, for example the typed refusal); never raise a timeout to hide a hang; token clients/servers/API tokens are removed completely. KNOWN SHARED CLASSES that are NOT yours (another lane fixes them in production code; skip those tests and list them in your report): (1) every failure whose message says `admin reply field '...': is a map` or `must refuse its map-valued reply` (lane mapres implements map-valued results in the client); (2) failures of guest/shamir procedures `wire identifier must use an u...` or `shamir_call` (lane hostad). FILE OWNERSHIP: the WRITE SET of your brief is the only thing you may edit; everything else is read-only; other lanes run in parallel on disjoint write sets; if you need a change outside your write set, say so in the final report. FINAL REPORT: per class the root cause (test stale or production wrong), the fix with file:line, and what remains open.
LANE clisync - shamir-client, shamir-sync and shamir-connect lib tests
SCOPE: 47 failing tests in your area, of which 3 are the map-valued class that is not yours.
FAILING CLASSES (panic text and panic site per class; the first 8 test names per class):
- CLASS (6 test(s)): panic text begins: bounded await must resolve, not hang: Elapsed(())
    - client::api::hostile_peer::export::missing_required_field_is_exact_static_decode_refusal  [panic site crates/client/shamir-client/src/tests/visibility/schema_migration/harness.rs:55]
    - client::api::hostile_peer::export::non_map_direct_record_is_exact_static_refusal  [panic site crates/client/shamir-client/src/tests/visibility/schema_migration/harness.rs:55]
    - client::api::hostile_peer::export::wrong_shaped_map_is_exact_static_decode_refusal  [panic site crates/client/shamir-client/src/tests/visibility/schema_migration/harness.rs:55]
    - client::api::hostile_peer::schema_migration::non_direct_record_is_typed_refusal  [panic site crates/client/shamir-client/src/tests/visibility/schema_migration/harness.rs:55]
    - client::api::hostile_peer::schema_migration::non_map_direct_record_is_typed_refusal  [panic site crates/client/shamir-client/src/tests/visibility/schema_migration/harness.rs:55]
    - client::api::hostile_peer::schema_migration::wrong_typed_shape_is_typed_refusal_and_repeatable  [panic site crates/client/shamir-client/src/tests/visibility/schema_migration/harness.rs:55]
- CLASS (5 test(s)): panic text begins: assertion `left == right` failed: QueryResult { receipt: None, records: [Full(Map({FieldId(2): Strin
    - sync::replication::tests::read_after_replication_tests::matrix_delete_filter  [panic site crates/server/shamir-sync/src/sync/replication/tests/read_after_replication_tests.rs:205]
    - sync::replication::tests::read_after_replication_tests::matrix_insert_multi_filter  [panic site crates/server/shamir-sync/src/sync/replication/tests/read_after_replication_tests.rs:205]
    - sync::replication::tests::read_after_replication_tests::matrix_insert_one_filter  [panic site crates/server/shamir-sync/src/sync/replication/tests/read_after_replication_tests.rs:205]
    - sync::replication::tests::read_after_replication_tests::matrix_two_tables_filter  [panic site crates/server/shamir-sync/src/sync/replication/tests/read_after_replication_tests.rs:205]
    - sync::replication::tests::read_after_replication_tests::matrix_update_filter  [panic site crates/server/shamir-sync/src/sync/replication/tests/read_after_replication_tests.rs:205]
- CLASS (2 test(s)): panic text begins: assertion `left == right` failed left: "an internal server error occurred (internal)" right: ""
    - client::api::request::hostile_input::named_error_refusal_is_typed_and_ping_recovers  [panic site crates/client/shamir-client/src/client/api/request/hostile_input.rs:310]
    - tests::logical_export::decode_tests::db_error_preserves_typed_code_and_message  [panic site crates/client/shamir-client/src/tests/visibility/logical_export/decode_tests.rs:341]
- CLASS (2 test(s)): panic text begins: assertion `left == right` failed left: "a limit, timeout or validation rule refused the request (val
    - tests::receipts::changes_since_tests::fail_closed_bounded_rejections_map_to_their_typed_variants  [panic site crates/client/shamir-client/src/tests/receipts/changes_since_tests.rs:228]
    - tests::schema_migration::refusal_tests::rust_migration_typed_fault_maps_to_definitive_server_rejection  [panic site crates/client/shamir-client/src/tests/visibility/schema_migration/refusal_tests.rs:445]
- CLASS (2 test(s)): panic text begins: missing Map({"v": Int(20)}) in [Map({"label": Str("one"), "v": Int(20)})]
    - sync::replication::tests::read_after_replication_tests::matrix_insert_one_projection  [panic site crates/server/shamir-sync/src/sync/replication/tests/read_after_replication_tests.rs:210]
    - sync::replication::tests::read_after_replication_tests::matrix_two_tables_projection  [panic site crates/server/shamir-sync/src/sync/replication/tests/read_after_replication_tests.rs:210]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed left: Some("internal:an internal server error occurred (internal)")
    - client::api::hostile_peer::schema_migration::in_flight_reason_surfaces_at_the_caller  [panic site crates/client/shamir-client/src/client/api/hostile_peer/schema_migration.rs:163]
- CLASS (1 test(s)): panic text begins: keys delete: Decode("truncated messagepack frame")
    - client::subscription::tests::projection_tests::typed_inner_decoder_decodes_the_section2_vectors  [panic site crates/client/shamir-client/src/client/subscription/tests/projection_tests.rs:75]
- CLASS (1 test(s)): panic text begins: named request body: Syntax("BatchOp requires the numeric wire codec; the named surface is removed")
    - tests::auth::strict_reply_tests::realistic_builder_request_bodies_pass_shared_preflight  [panic site crates/client/shamir-client/src/tests/auth/strict_reply_tests.rs:194]
- CLASS (1 test(s)): panic text begins: numeric depth limit passes: Decode(Syntax("strict decode refused: messagepack nesting exceeds the de
    - tests::auth::strict_reply_tests::reply_consumption_depth_and_kind_refusals_are_typed  [panic site crates/client/shamir-client/src/tests/auth/strict_reply_tests.rs:163]
- CLASS (1 test(s)): panic text begins: child failed for Numeric: ExitStatus(unix_wait_status(25856))
    - tests::auth::strict_reply_tests::reply_depth_100000_is_refused_in_child_process  [panic site crates/client/shamir-client/src/tests/auth/strict_reply_tests.rs:138]
- CLASS (1 test(s)): panic text begins: ref-bearing row lowers: Dictionary(UnknownField("pick"))
    - tests::interner::marker_retention_tests::rv_client_1c94bb52_refbearing_batch_is_sent_executable  [panic site crates/client/shamir-client/src/tests/interner/marker_retention_tests.rs:618]
- CLASS (1 test(s)): panic text begins: $expr marker must stay an executable operand node, got Some(Array([Executable(Expr { expr: FilterExp
    - tests::interner::marker_retention_tests::rv_client_6f13e5aa_expr_marker_stays_executable  [panic site crates/client/shamir-client/src/tests/interner/marker_retention_tests.rs:381]
- CLASS (1 test(s)): panic text begins: named map remains valid: Encode(Syntax("BatchOp requires the numeric wire codec; the named surface i
    - tests::logical_export::decode_tests::named_export_still_accepts_legacy_direct_receipt_map  [panic site crates/client/shamir-client/src/tests/visibility/logical_export/decode_tests.rs:749]
- CLASS (1 test(s)): panic text begins: unknown direct map fails closed at named receipt decode without echo: Encode(Syntax("BatchOp require
    - tests::logical_export::decode_tests::unknown_receipt_field_fails_closed_without_echo  [panic site crates/client/shamir-client/src/tests/visibility/logical_export/decode_tests.rs:485]
- CLASS (1 test(s)): panic text begins: called `Result::unwrap()` on an `Err` value: Decode(Syntax("invalid type: integer `0`, expected a st
    - tests::receipts::changes_since_tests::numeric_changes_since_refuses_direct_payload  [panic site crates/client/shamir-client/src/tests/receipts/changes_since_tests.rs:75]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed: delta epoch must be CAS-maxed into the cache left: 0 right: 5
    - tests::receipts::client_ops_tests::execute_with_receipts_sends_one_implicit_execute_and_extracts  [panic site crates/client/shamir-client/src/tests/receipts/client_ops_tests.rs:198]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed: the matching in-doubt event resolves with reason and index left: I
    - tests::schema_migration::lost_apply_tests::rust_migration_resolver_reports_in_doubt_with_reason_for_matching_in_flight  [panic site crates/client/shamir-client/src/tests/visibility/schema_migration/lost_apply_tests.rs:292]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed left: "the caller is not allowed to perform this operation (access_
    - tests::schema_migration::refusal_tests::rust_migration_distinct_typed_fault_codes_render_distinctly  [panic site crates/client/shamir-client/src/tests/visibility/schema_migration/refusal_tests.rs:476]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed left: "the request was refused as invalid (invalid_request)" right:
    - tests::schema_migration::refusal_tests::rust_migration_old_server_unknown_operation_maps_to_unsupported_server  [panic site crates/client/shamir-client/src/tests/visibility/schema_migration/refusal_tests.rs:387]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed: the typed fault renders through the shared §15 prose renderer left
    - tests::schema_migration::typed_slot_tests::numeric_status_reads_the_typed_record_with_in_doubt_evidence  [panic site crates/client/shamir-client/src/tests/visibility/schema_migration/typed_slot_tests.rs:145]
- CLASS (1 test(s)): panic text begins: refusal must name the assigned op slot exactly, got protocol: numeric dial: the reply results carry 
    - tests::schema_migration::typed_slot_tests::numeric_status_refuses_a_result_at_a_wrong_op_slot  [panic site crates/client/shamir-client/src/tests/visibility/schema_migration/typed_slot_tests.rs:276]
- CLASS (1 test(s)): panic text begins: assertion failed: matches!(mapped, ClientError::Db { code, message } if code == "internal" && messag
    - tests::visibility::outcome_tests::typed_errors_use_wire_fields_not_message_parsing  [panic site crates/client/shamir-client/src/tests/visibility/outcome_tests.rs:110]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed: exact complete-snapshot wire bytes left: [134, 0, 162, 100, 98, 1,
    - common::tests::message_tests::dictionary_snapshot_tests::complete_snapshot_pins_exact_wire_bytes  [panic site crates/net/shamir-connect/src/common/tests/message_tests/dictionary_snapshot_tests.rs:51]
- CLASS (1 test(s)): panic text begins: assertion failed: from_slice::<RepoDictionarySnapshot>(&trailing).is_err()
    - common::tests::message_tests::dictionary_snapshot_tests::snapshot_serde_impls_reject_hostile_trailing_bytes_and_bare_scalars  [panic site crates/net/shamir-connect/src/common/tests/message_tests/dictionary_snapshot_tests.rs:184]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed: an identity/epoch fence trip must quarantine the subscription left
    - sync::replication::identity_fence::tests::completed_reseed_fence_tests::epoch_mismatch_marks_subscription_resync_required  [panic site crates/server/shamir-sync/src/sync/replication/identity_fence/tests/completed_reseed_fence_tests.rs:288]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed left: None right: Some("seed_wrong_history_epoch")
    - sync::replication::identity_fence::tests::completed_reseed_fence_tests::negative_control_without_quarantine_state_is_not_resync_required  [panic site crates/server/shamir-sync/src/sync/replication/identity_fence/tests/completed_reseed_fence_tests.rs:306]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed left: None right: Some("resync_required")
    - sync::replication::identity_fence::tests::completed_reseed_fence_tests::quarantined_subscription_fences_reads_but_not_status  [panic site crates/server/shamir-sync/src/sync/replication/identity_fence/tests/completed_reseed_fence_tests.rs:391]
- CLASS (1 test(s)): panic text begins: expected an output-slot projection row, got Full(Map({FieldId(3): String("leader"), FieldId(2): Int(
    - sync::replication::tests::interner_collision_tests::separate_table_index_occupies_ids_but_named_select_converges  [panic site crates/server/shamir-sync/src/sync/replication/tests/interner_collision_tests.rs:218]
- CLASS (1 test(s)): panic text begins: missing Map({"v": Int(20)}) in [Map({"label": Str("two"), "v": Int(20)})]
    - sync::replication::tests::read_after_replication_tests::matrix_delete_projection  [panic site crates/server/shamir-sync/src/sync/replication/tests/read_after_replication_tests.rs:210]
- CLASS (1 test(s)): panic text begins: missing Map({"v": Int(10)}) in [Map({"label": Str("one"), "v": Int(10)}), Map({"label": Str("two"), 
    - sync::replication::tests::read_after_replication_tests::matrix_insert_multi_projection  [panic site crates/server/shamir-sync/src/sync/replication/tests/read_after_replication_tests.rs:210]
- CLASS (1 test(s)): panic text begins: missing Map({"v": Int(20)}) in [Map({"label": Str("one"), "v": Int(20)}), Map({"label": Str("two"), 
    - sync::replication::tests::read_after_replication_tests::matrix_update_projection  [panic site crates/server/shamir-sync/src/sync/replication/tests/read_after_replication_tests.rs:210]
FAILING TESTS WITHOUT A CAPTURED PANIC LINE (4; usually a consequence of another test, a timeout or a runtime-job panic; find the cause from the source):
    - sync::replication::identity_fence::tests::epoch_order_tests::supervisor_persists_identity_reason_despite_stale_leader_epoch
    - sync::replication::identity_fence::tests::identity_fence_tests::supervisor_marks_status_with_typed_reason_and_identities
    - sync::replication::tests::recovery_gap::consumer_tests::cold_reopen_reconciles_events_for_consumer_and_supervisor
    - sync::replication::tests::recovery_gap::consumer_tests::explicit_persisted_gap_stops_consumer_and_supervisor_but_not_beyond_h
WRITE SET: crates/client/shamir-client/**, crates/server/shamir-sync/**, crates/net/shamir-connect/** (tests and, when proven, production code). Lane mapres edits shamir-client decoding of map-valued replies: do not touch the reply decoding paths for admin results.
MUST STAY GREEN: clippy -D warnings --all-targets on every crate you touch (the orchestrator runs it): no unused imports, no dead code after you delete or replace a helper; every file under 1000 lines; every touched folder at most 7 direct entries.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane `cargo` itself is blocked; the ONLY compile access is the command `lanegate <crate> [<crate> ...]` (fmt + clippy -D warnings --all-targets + layout for the crates you touched, serialized through the machine-wide queue; it may wait in the queue and run 10-40 minutes: run it in the foreground and wait for it, do not start cargo any other way). When your edits are complete run `lanegate` once, fix EVERY error it prints, run it again until it prints fmt_rc=0, clippy_rc=0 and layout_rc=0 (a failing layout check on a folder you did not touch is pre-existing: say so), and only then write the final report. Never run any test, build, tsc or vitest. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
