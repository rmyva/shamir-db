Lane of the field-id wire program on the fork-only integration branch numeric-fk-int-2210 (numeric FieldId/OpSlot/ScopeTable wire; oracle docs docs/dev-artifacts/design/field-id-wire.md, field-id-dictionary-delivery.md; read the sections your task names). THIS worktree is based on the integration head, which compiles and passes fmt and clippy -D warnings --all-targets on Windows and Linux. EVIDENCE: the first full-tier GitHub CI run of this branch: lib tests 442 of 13409 failed and integration 294 of 1698 failed on Linux (Windows has the same classes). The classes below are cut from that log. You cannot execute anything (builds, tests, cargo, npm, tsc, vitest are banned for you): you work from source, the design and the excerpts; the orchestrator runs the gates and may run narrow tests. OWNER DECISIONS (binding): backward compatibility may be broken freely; the Rust numeric codec and DTOs under crates/query/shamir-query-types are authoritative; adapt implementation AND tests; decide per class whether the TEST is stale (named-surface assumption, fixture, missing scope/dictionary, old error name) or the PRODUCTION code is wrong, and say which in the report; never weaken an assertion; never delete a test to get green (a test of retired behaviour is rewritten to assert the NEW behaviour, for example the typed refusal); never raise a timeout to hide a hang; token clients/servers/API tokens are removed completely. KNOWN SHARED CLASSES that are NOT yours (another lane fixes them in production code; skip those tests and list them in your report): (1) every failure whose message says `admin reply field '...': is a map` or `must refuse its map-valued reply` (lane mapres implements map-valued results in the client); (2) failures of guest/shamir procedures `wire identifier must use an u...` or `shamir_call` (lane hostad). FILE OWNERSHIP: the WRITE SET of your brief is the only thing you may edit; everything else is read-only; other lanes run in parallel on disjoint write sets; if you need a change outside your write set, say so in the final report. FINAL REPORT: per class the root cause (test stale or production wrong), the fix with file:line, and what remains open.
LANE srvlib3 - shamir-server lib tests outside db_handler: server launcher, boot config, subscriptions, hostile input
SCOPE: 67 failing tests in your area, of which 1 are the map-valued class that is not yours.
FAILING CLASSES (panic text and panic site per class; the first 8 test names per class):
- CLASS (16 test(s)): panic text begins: called `Result::unwrap()` on an `Err` value: Message("unknown field `tokens`, expected one of `data_
    - boot::config::backup_schedule_tests::launch_resolution_rejects_overlap_and_syntax_rejects_invalid_roots  [panic site crates/server/shamir-server/src/boot/config/tests/backup_schedule_tests.rs:269]
    - boot::config::backup_schedule_tests::launch_preflight_refuses_an_invalid_schedule_without_touching_the_data_dir  [panic site crates/server/shamir-server/src/boot/config/tests/backup_schedule_tests.rs:314]
    - boot::config::backup_schedule_tests::omitted_backup_is_disabled_and_enabled_block_has_defaults  [panic site crates/server/shamir-server/src/boot/config/tests/backup_schedule_tests.rs:53]
    - boot::config::backup_schedule_tests::retention_bounds_keep_last  [panic site crates/server/shamir-server/src/boot/config/tests/backup_schedule_tests.rs:205]
    - boot::config::backup_schedule_tests::refuses_link_roots_and_canonical_overlap_via_alias  [panic site crates/server/shamir-server/src/boot/config/tests/backup_schedule_tests.rs:349]
    - boot::config::backup_schedule_tests::syntax_validation_tolerates_a_missing_backup_mount_but_launch_resolution_refuses  [panic site crates/server/shamir-server/src/boot/config/tests/backup_schedule_tests.rs:216]
    - boot::config::tests::durability_tests::all_four_deployment_examples_parse_and_validate  [panic site crates/server/shamir-server/src/boot/config/tests/durability_tests.rs:124]
    - boot::config::tests::durability_tests::completed_reseed_parses_and_resolves_to_completed_reseed_policy  [panic site crates/server/shamir-server/src/boot/config/tests/durability_tests.rs:77]
- CLASS (4 test(s)): panic text begins: row must contain its string _id
    - engine::subscriptions::tests::bridge::bridge_snapshot_cut_tests::committed_after_s_is_journal_only  [panic site crates/server/shamir-server/src/engine/subscriptions/tests/bridge/bridge_snapshot_cut_tests.rs:552]
    - engine::subscriptions::tests::bridge::bridge_snapshot_cut_tests::committed_through_s_is_snapshot_only  [panic site crates/server/shamir-server/src/engine/subscriptions/tests/bridge/bridge_snapshot_cut_tests.rs:552]
    - engine::subscriptions::tests::bridge::bridge_snapshot_cut_tests::resume_precedes_snapshot_ready_and_live  [panic site crates/server/shamir-server/src/engine/subscriptions/tests/bridge/bridge_snapshot_cut_tests.rs:552]
    - engine::subscriptions::tests::bridge::bridge_snapshot_cut_tests::two_targets_share_s  [panic site crates/server/shamir-server/src/engine/subscriptions/tests/bridge/bridge_snapshot_cut_tests.rs:552]
- CLASS (3 test(s)): panic text begins: assertion `left == right` failed left: Null right: Str("seed")
    - engine::subscriptions::tests::bridge::bridge_codec_reactive_tests::reactive_batch_failure_is_visible_and_per_codec  [panic site crates/server/shamir-server/src/engine/subscriptions/tests/bridge/bridge_codec_reactive_tests.rs:153]
    - engine::subscriptions::tests::bridge::bridge_codec_reactive_tests::reactive_batch_success_payloads_stay_per_codec  [panic site crates/server/shamir-server/src/engine/subscriptions/tests/bridge/bridge_codec_reactive_tests.rs:153]
    - engine::subscriptions::tests::bridge::bridge_ordering_tests::snapshot_handoff_uses_pre_query_cut_and_preserves_ready_order  [panic site crates/server/shamir-server/src/engine/subscriptions/tests/bridge/bridge_ordering_tests.rs:575]
- CLASS (3 test(s)): panic text begins: server.example.ktav must parse: Parse("unknown field `tokens`, expected one of `data_dir`, `durabili
    - tests::boot::config_tests::reference_example_parses_and_validates  [panic site crates/server/shamir-server/src/tests/boot/config_tests.rs:174]
    - tests::observability::logging_level_validation_tests::bad_level_is_rejected_and_lists_valid_levels  [panic site crates/server/shamir-server/src/tests/observability/logging_level_validation_tests.rs:27]
    - tests::observability::logging_level_validation_tests::every_valid_level_passes_validation  [panic site crates/server/shamir-server/src/tests/observability/logging_level_validation_tests.rs:27]
- CLASS (2 test(s)): panic text begins: granted subscription id
    - engine::subscriptions::tests::bridge::bridge_codec_pair_tests::concurrent_named_and_numeric_bridges_decode_records_and_keys  [panic site crates/server/shamir-server/src/engine/subscriptions/tests/bridge/bridge_codec_pair_tests.rs:158]
    - engine::subscriptions::tests::bridge::bridge_codec_pair_tests::concurrent_numeric_and_named_bridges_decode_keys_and_records_reverse_order  [panic site crates/server/shamir-server/src/engine/subscriptions/tests/bridge/bridge_codec_pair_tests.rs:158]
- CLASS (1 test(s)): panic text begins: called `Result::unwrap()` on an `Err` value: Parse("unknown field `tokens`, expected one of `data_di
    - boot::config::backup_schedule_tests::ktav_accepts_custom_values_and_refuses_invalid_schema  [panic site crates/server/shamir-server/src/boot/config/tests/backup_schedule_tests.rs:82]
- CLASS (1 test(s)): panic text begins: fixture must parse: Parse("unknown field `tokens`, expected one of `data_dir`, `durability`, `transa
    - boot::config::tests::ktav_hostile_tests::accepted_seed_control_decodes_stably  [panic site crates/server/shamir-server/src/boot/config/tests/ktav_hostile_tests.rs:153]
- CLASS (1 test(s)): panic text begins: complete producer document must decode
    - boot::config::tests::ktav_hostile_tests::every_proper_prefix_of_seed_header_refuses  [panic site crates/server/shamir-server/src/boot/config/tests/ktav_hostile_tests.rs:224]
- CLASS (1 test(s)): panic text begins: assertion failed: !valid_parse
    - boot::config::tests::ktav_hostile_tests::inflated_scalars_end_in_typed_refusals  [panic site crates/server/shamir-server/src/boot/config/tests/ktav_hostile_tests.rs:326]
- CLASS (1 test(s)): panic text begins: assertion failed: Config::from_file(&path).is_ok()
    - boot::config::tests::ktav_hostile_tests::refusal_is_pure_and_repeatable  [panic site crates/server/shamir-server/src/boot/config/tests/ktav_hostile_tests.rs:435]
- CLASS (1 test(s)): panic text begins: assertion failed: control.is_ok() && control.unwrap().validate().is_ok()
    - boot::config::tests::ktav_hostile_tests::trailing_bytes_refuse_with_valid_control  [panic site crates/server/shamir-server/src/boot/config/tests/ktav_hostile_tests.rs:357]
- CLASS (1 test(s)): panic text begins: the original listener-bind boot error must be preserved: listener bind: tcp 127.0.0.1:43617: tcp bin
    - engine::server::server_launcher::launch::rollback_cleanup_tests::a_clean_failed_launch_after_the_stores_open_releases_lock_for_retry  [panic site crates/server/shamir-server/src/engine/server/server_launcher/tests/shutdown/rollback_cleanup_tests.rs:361]
- CLASS (1 test(s)): panic text begins: the original listener-bind boot error must be preserved: listener bind: tcp 127.0.0.1:40669: tcp bin
    - engine::server::server_launcher::launch::rollback_cleanup_tests::a_real_failed_launch_after_the_stores_open_reports_real_cleanup_and_retry_is_already_running  [panic site crates/server/shamir-server/src/engine/server/server_launcher/tests/shutdown/rollback_cleanup_tests.rs:566]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed: the original listener-bind failure's text must be returned unchang
    - engine::server::server_launcher::launch::rollback_cleanup_tests::failed_launch_keeps_instance_lock_when_final_store_barrier_is_not_released  [panic site crates/server/shamir-server/src/engine/server/server_launcher/tests/shutdown/rollback_cleanup_tests.rs:464]
- CLASS (1 test(s)): panic text begins: assertion `left == right` failed left: None right: Some(Str("allowed"))
    - engine::subscriptions::tests::bridge::bridge_snapshot_cut_tests::snapshot_preserves_actor_filters_and_authorization  [panic site crates/server/shamir-server/src/engine/subscriptions/tests/bridge/bridge_snapshot_cut_tests.rs:734]
- CLASS (1 test(s)): panic text begins: default limits must not trigger a query-count rejection
    - engine::subscriptions::tests::flow::reactive_limits_tests::reactive_batch_honours_restrictive_query_limits  [panic site crates/server/shamir-server/src/engine/subscriptions/tests/flow/reactive_limits_tests.rs:106]
- CLASS (1 test(s)): panic text begins: row key must be the row's string _id
    - engine::subscriptions::tests::quarantine::quarantine_termination_tests::live_bridge_terminates_on_quarantine_and_stops_delivery  [panic site crates/server/shamir-server/src/engine/subscriptions/tests/quarantine/quarantine_termination_tests.rs:139]
- CLASS (1 test(s)): panic text begins: {name} must parse: Parse("unknown field `tokens`, expected one of `data_dir`, `durability`, `transac
    - tests::boot::config_tests::shipped_profiles_leave_experimental_migration_api_disabled  [panic site crates/server/shamir-server/src/tests/boot/config_tests.rs:522]
- CLASS (1 test(s)): panic text begins: case seed_control: valid bytes must reach the DB layer's typed scope fence (AccessDenied), got Error
    - tests::engine::hostile_input::entry_dispatch::dispatch_fuzz_tests::accepted_seed_control_reaches_db_layer  [panic site crates/server/shamir-server/src/tests/engine/hostile_input/entry_dispatch/dispatch_fuzz_tests.rs:63]
- CLASS (1 test(s)): panic text begins: case nesting_bomb: nesting worker thread dropped the completion channel without sending (worker pani
    - tests::engine::hostile_input::entry_dispatch::dispatch_fuzz_tests::deep_nested_where_value_decodes_within_stack_budget  [panic site crates/server/shamir-server/src/tests/engine/hostile_input/entry_dispatch/dispatch_fuzz_tests.rs:354]
- CLASS (1 test(s)): panic text begins: case control_after_refusals: valid bytes must reach the DB layer's typed scope fence (AccessDenied),
    - tests::engine::hostile_input::entry_dispatch::dispatch_fuzz_tests::empty_every_prefix_and_every_replacement_refuse_typed  [panic site crates/server/shamir-server/src/tests/engine/hostile_input/entry_dispatch/dispatch_fuzz_tests.rs:63]
- CLASS (1 test(s)): panic text begins: case control_after_random: valid bytes must reach the DB layer's typed scope fence (AccessDenied), g
    - tests::engine::hostile_input::entry_dispatch::dispatch_fuzz_tests::random_bodies_refuse_typed  [panic site crates/server/shamir-server/src/tests/engine/hostile_input/entry_dispatch/dispatch_fuzz_tests.rs:63]
- CLASS (1 test(s)): panic text begins: case numeric_depth_cap_at: valid bytes must reach the DB layer's typed scope fence (AccessDenied), g
    - tests::engine::hostile_input::entry_dispatch::dispatch_fuzz_tests::request_above_encoded_depth_cap_refuses_typed_before_recursion  [panic site crates/server/shamir-server/src/tests/engine/hostile_input/entry_dispatch/dispatch_fuzz_tests.rs:63]
- CLASS (1 test(s)): panic text begins: case depth_cap_at: worker thread dropped the completion channel without sending (worker panicked bef
    - tests::engine::hostile_input::entry_dispatch::dispatch_fuzz_tests::request_at_encoded_depth_cap_traverses_gate_on_nominal_stack  [panic site crates/server/shamir-server/src/tests/engine/hostile_input/entry_dispatch/dispatch_fuzz_tests.rs:507]
- CLASS (1 test(s)): panic text begins: profile must parse: Parse("unknown field `tokens`, expected one of `data_dir`, `durability`, `transa
    - tests::engine::server_result_enforcement_config_tests::server_result_enforcement_shipped_profiles_parse_and_validate  [panic site crates/server/shamir-server/src/tests/engine/server_result_enforcement_config_tests.rs:52]
FAILING TESTS WITHOUT A CAPTURED PANIC LINE (19; usually a consequence of another test, a timeout or a runtime-job panic; find the cause from the source):
    - engine::server::server_launcher::tests::activity_gauge_binding_tests::activity_gauges_scrape_live_counts_from_the_production_boot_handler
    - engine::server::server_launcher::tests::activity_gauge_binding_tests::launched_tls_scram_cancel_wakes_budget_parked_write
    - engine::server::server_launcher::tests::backup::backup_alert_failure_tests::live_alert_failure_streak_tracks_and_resets_on_the_real_metrics_route
    - engine::server::server_launcher::tests::backup::backup_alert_retention_tests::live_alert_retention_failure_reaches_the_real_metrics_route
    - engine::server::server_launcher::tests::backup::backup_alert_success_tests::live_alert_success_inputs_reach_the_real_metrics_route
    - engine::server::server_launcher::tests::backup::backup_schedule_tests::production_spawn_joins_the_parked_scheduler_and_binds_the_root_token
    - engine::server::server_launcher::tests::backup::backup_schedule_tests::scheduled_backups_verify_prune_and_export_metrics_on_a_real_server
    - engine::server::server_launcher::tests::backup::backup_schedule_tests::shutdown_waits_for_parked_retention_and_binds_the_root_token
    - engine::server::server_launcher::tests::backup::default_main_restore_tests::launcher_default_main_online_snapshot_restores_through_public_route
    - engine::server::server_launcher::tests::cancel::shapes_gauge_tests::shapes_tracked_gauge_counts_distinct_shapes_until_admin_reset
    - engine::server::server_launcher::tests::load_metrics_binding_tests::load_metrics_scrape_live_sources_from_this_boot
    - engine::server::server_launcher::tests::shutdown::shutdown_deadline_tests::normal_shutdown_joins_the_scheduled_worker_before_the_repository_flush
    - engine::server::server_launcher::tests::shutdown::shutdown_deadline_tests::owned_mutation_join::shutdown_joins_owned_mutation_worker_before_flush
    - engine::server::server_launcher::tests::shutdown::shutdown_deadline_tests::owner_lock::cancelled_shutdown_leaks_the_lock_until_process_exit
    - engine::server::server_launcher::tests::shutdown::shutdown_deadline_tests::owner_lock::owner_drain_expired_backup_join_keeps_the_lock
    - engine::server::server_launcher::tests::shutdown::shutdown_deadline_tests::owner_lock::release_sources_stop_before_the_repository_flush
    - engine::server::server_launcher::tests::shutdown::shutdown_deadline_tests::settlement_tests::an_outer_timeout_does_not_release_the_lock
    - engine::server::server_launcher::tests::shutdown::shutdown_deadline_tests::shutdown_deadline_does_not_abandon_the_scheduled_worker
    - tests::engine::connection::dictionary_snapshot_tests::mid_session_grant_is_not_pushed_until_next_snapshot_call
WRITE SET: crates/server/shamir-server/src/engine/server/**, crates/server/shamir-server/src/boot/**, crates/server/shamir-server/src/engine/subscriptions/**, crates/server/shamir-server/src/tests/**, and config example/fixture files used by those tests (for example server.example.ktav and reference fixtures that still carry the removed `tokens` section or `kind: http` listeners: the removed config keys must be deleted from them). Siblings: srvdbh1 and srvdbh2 own db_handler; tokclean owns shamir-server/shell/**.
MUST STAY GREEN: clippy -D warnings --all-targets on every crate you touch (the orchestrator runs it): no unused imports, no dead code after you delete or replace a helper; every file under 1000 lines; every touched folder at most 7 direct entries.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane `cargo` itself is blocked; the ONLY compile access is the command `lanegate <crate> [<crate> ...]` (fmt + clippy -D warnings --all-targets + layout for the crates you touched, serialized through the machine-wide queue; it may wait in the queue and run 10-40 minutes: run it in the foreground and wait for it, do not start cargo any other way). When your edits are complete run `lanegate` once, fix EVERY error it prints, run it again until it prints fmt_rc=0, clippy_rc=0 and layout_rc=0 (a failing layout check on a folder you did not touch is pre-existing: say so), and only then write the final report. Never run any test, build, tsc or vitest. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
