# Error codes

Every fault carries a number and a label (`WireFaultCode`). "Retry" marks the
codes the clients treat as safe to repeat; after any other error do not repeat
a write without checking its effect. "Action" is the recovery the clients name
(codes 38 and up).

The table is checked against the code by a test of `shamir-query-types`.

| Code | Label | Meaning | Retry | Action |
|---|---|---|---|---|
| 0 | `invalid_request` | Invalid request |  |  |
| 1 | `unknown_field_id` | Unknown field id |  |  |
| 2 | `dictionary_mismatch` | Dictionary mismatch |  |  |
| 3 | `access_denied` | Access denied |  |  |
| 4 | `interner_quota_exceeded` | Interner quota exceeded |  |  |
| 5 | `bad_slot` | Bad slot |  |  |
| 6 | `validation` | Validation failed |  |  |
| 7 | `unique_violation` | Unique violation |  |  |
| 8 | `fk_violation` | Foreign key violation |  |  |
| 9 | `unsupported_operation` | Unsupported operation |  |  |
| 10 | `internal` | Internal error |  |  |
| 11 | `conflicting_binding` | Conflicting binding |  |  |
| 12 | `missing_binding` | Missing binding |  |  |
| 13 | `ambiguous_output` | Ambiguous output |  |  |
| 14 | `wal_durability` | WAL durability failure |  |  |
| 15 | `tx_conflict` | Transaction conflict | yes |  |
| 16 | `version_conflict` | Version conflict |  |  |
| 17 | `wal_requires_reopen` | WAL requires reopen |  |  |
| 18 | `wal_outcome_unknown` | WAL outcome unknown |  |  |
| 19 | `wal_retention_exceeded` | WAL retention limit exceeded | yes |  |
| 20 | `commit_admission_refused` | Commit admission refused |  |  |
| 21 | `cancelled` | Cancelled |  |  |
| 22 | `table_migrating` | Table is migrating |  |  |
| 23 | `call_in_tx_not_supported` | Call inside a transaction is not supported |  |  |
| 24 | `unbound_param` | Unbound parameter |  |  |
| 25 | `tx_expired` | Transaction expired |  |  |
| 26 | `skip_aborted` | Skipped op aborted |  |  |
| 27 | `as_of_future_version` | As-of version is in the future |  |  |
| 28 | `as_of_reopen_required` | As-of read requires reopen |  |  |
| 29 | `visibility_future_version` | Visibility version is in the future |  |  |
| 30 | `visibility_wait_invalid` | Invalid visibility wait |  |  |
| 31 | `write_committed_visibility_pending` | Write committed but visibility is pending |  |  |
| 32 | `resync_required` | Resynchronization required |  |  |
| 33 | `as_of_visibility_timeout` | As-of visibility wait timed out |  |  |
| 34 | `cursor_expired` | Cursor expired |  |  |
| 35 | `cursor_limit_exceeded` | Cursor limit exceeded |  |  |
| 36 | `cursor_page_too_large` | Cursor page too large |  |  |
| 37 | `cursor_temporal_not_supported` | Cursor temporal navigation not supported |  |  |
| 38 | `unknown_db` | Unknown database |  | `correct_or_refresh_selection` |
| 39 | `unknown_repo` | Unknown repository |  | `correct_or_refresh_selection` |
| 40 | `unknown_table` | Unknown table |  | `refresh_schema_or_correct_table` |
| 41 | `cursor_not_found` | Cursor not found |  | `discard_handle` |
| 42 | `not_found` | Not found |  | `refresh_handle` |
| 43 | `exists` | Already exists |  | `inspect_or_idempotent` |
| 44 | `still_referenced` | Still referenced |  | `remove_dependencies_or_cascade` |
| 45 | `online_export_not_found` | Online export not found |  | `discard_handle` |
| 46 | `online_export_unavailable` | Online export unavailable |  | `check_availability` |
| 47 | `online_export_already_running` | Online export already running |  | `inspect_or_wait_job` |
| 48 | `online_export_scope_unavailable` | Online export scope unavailable | yes | `refresh_or_backoff` |
| 49 | `backup_already_running` | Backup already running |  | `inspect_or_wait_job` |
| 50 | `backup_unavailable` | Backup unavailable |  | `check_availability` |
| 51 | `migration_restart_required` | Migration restart required |  | `restart_migration` |
| 52 | `migration_state_changed` | Migration state changed |  | `refresh_state` |
| 53 | `migration_residual_lag` | Migration residual lag | yes | `retry_after_catch_up` |
| 54 | `replication_destination_bound` | Replication destination bound |  | `resolve_binding` |
| 55 | `replication_destination_quarantined` | Replication destination quarantined |  | `quarantine_recovery` |
| 56 | `pending_creation_barrier` | Subscription creation pending |  | `finish_pending_creation` |
| 57 | `index_drain_in_progress` | Index drain in progress | yes | `wait_for_transition` |
| 58 | `server_shutting_down` | Server shutting down |  | `reconnect_and_reconcile` |
| 59 | `result_too_large` | Result too large |  | `reduce_result_size` |
| 60 | `schema_migration_in_progress` | A schema migration is in progress | yes | `wait_for_transition` |
| 61 | `schema_migration_in_doubt` | A schema migration is unresolved |  | `reconcile_migration` |
| 62 | `schema_migration_checksum_mismatch` | Schema migration checksum mismatch |  | `correct_migration_set` |
| 63 | `schema_migration_gap` | Schema migration ordinal gap |  | `correct_migration_set` |
| 64 | `schema_migration_predecessor_mismatch` | Schema migration predecessor mismatch |  | `refresh_state` |
| 65 | `schema_migration_follower_read_only` | Schema migrations are refused on a follower | yes | `connect_to_primary` |
| 66 | `schema_migration_durability_unavailable` | Schema migration journal is unavailable |  | `check_availability` |
| 67 | `schema_migration_postcondition_failed` | Schema migration postcondition failed |  | `reconcile_migration` |
| 68 | `schema_migration_identity_mismatch` | Schema migration targets a different database |  | `correct_or_refresh_selection` |
| 69 | `schema_migration_operation_deferred` | Schema migration operation is deferred |  | `correct_migration_set` |
| 70 | `server_busy` | Server busy | yes | `retry_with_backoff` |
| 71 | `user_exists` | User already exists |  | `inspect_or_idempotent` |
| 72 | `tx_not_found` | Transaction handle not found |  | `discard_handle` |
| 73 | `tx_too_large` | Transaction too large |  | `discard_handle` |
| 74 | `tx_handle_conflict` | Transaction handle conflict | yes | `retry_with_backoff` |
| 75 | `timeout` | Execution time budget exceeded |  | `inspect_or_idempotent` |
| 76 | `lock_timeout` | Lock timeout | yes | `retry_with_backoff` |
| 77 | `read_only_replica` | Node is a read-only replica | yes | `connect_to_primary` |
| 78 | `online_backup_follower_read_only` | Online backup control is refused on a follower | yes | `connect_to_primary` |
| 79 | `permission_denied` | Permission denied |  | `check_privileges` |
| 80 | `hmac_required` | HMAC tag required |  | `sign_request` |
| 81 | `hmac_mismatch` | HMAC tag mismatch |  | `sign_request` |
| 82 | `invalid_owner` | Invalid owner or group |  | `correct_or_refresh_selection` |
| 83 | `backup_invalid_destination` | Invalid backup destination |  | `correct_or_refresh_selection` |
| 84 | `backup_io_error` | Backup I/O error |  | `check_availability` |
| 85 | `nesting_too_deep` | The request is nested past a server limit; simplify it |  | `simplify_request` |
| 86 | `missing_required` | Required field missing |  | `correct_record` |
| 87 | `type_mismatch` | Field type mismatch |  | `correct_record` |
| 88 | `out_of_range` | Value out of range |  | `correct_record` |
| 89 | `not_in_enum` | Value not in the allowed set |  | `correct_record` |
| 90 | `wrong_length` | Wrong length |  | `correct_record` |
| 91 | `too_short` | Value too short |  | `correct_record` |
| 92 | `too_long` | Value too long |  | `correct_record` |
| 93 | `null_not_allowed` | Null not allowed |  | `correct_record` |
| 94 | `bad_format` | Bad format |  | `correct_record` |
| 95 | `compare_violation` | Field comparison violated |  | `correct_record` |
| 96 | `fk_requires_index` | Foreign key requires an index |  | `create_index` |
| 97 | `unique_requires_index` | Unique rule requires an index |  | `create_index` |
| 98 | `rename_index_failed` | Index rename failed |  | `refresh_state` |
| 99 | `cross_family_collision` | Index name exists in several index families |  | `correct_or_refresh_selection` |
| 100 | `repository_replaced` | Repository replaced while the batch was running |  | `refresh_state` |
| 101 | `gateway_op_disallowed` | Operation not allowed from a function |  | `simplify_request` |
| 102 | `invalid_username` | Invalid username |  | `correct_or_refresh_selection` |
| 103 | `tx_already_open` | A transaction is already open |  | `discard_handle` |
| 104 | `tx_wrong_db` | Transaction belongs to another database |  | `correct_or_refresh_selection` |
| 105 | `tx_wrong_repo` | Transaction belongs to another repository |  | `discard_handle` |
| 106 | `unknown_repo_scope` | Repository missing from the request scopes |  | `correct_or_refresh_selection` |
| 107 | `buffer_config_no_effect` | Buffer configuration would have no effect |  | `correct_or_refresh_selection` |
| 108 | `cursor_id_conflict` | Cursor id conflict | yes | `retry_with_backoff` |
| 109 | `unsupported_query_version` | Unsupported query language version |  | `check_availability` |
| 110 | `transaction_aborted` | Transaction aborted |  | `refresh_state` |
| 111 | `tx_rollback_only` | Roll back the transaction and start again |  | `rollback_and_restart` |
| 112 | `as_of_below_history_floor` | As-of point is older than the kept history |  | `correct_or_refresh_selection` |
