// What the application does about a fault, as `FAULT_CODE_CLIENT_ACTION` of
// `@shamir/client`. Kept here: errors exist without the optional peer.

'use strict';

const ACTIONS = {
  correct_or_refresh_selection: ['unknown_db', 'unknown_repo', 'schema_migration_identity_mismatch',
    'invalid_owner', 'backup_invalid_destination', 'cross_family_collision', 'invalid_username',
    'tx_wrong_db', 'unknown_repo_scope', 'buffer_config_no_effect'],
  refresh_schema_or_correct_table: ['unknown_table'],
  discard_handle: ['cursor_not_found', 'online_export_not_found', 'tx_not_found', 'tx_too_large',
    'tx_already_open', 'tx_wrong_repo'],
  refresh_handle: ['not_found'],
  inspect_or_idempotent: ['exists', 'user_exists', 'timeout'],
  remove_dependencies_or_cascade: ['still_referenced'],
  check_availability: ['online_export_unavailable', 'backup_unavailable',
    'schema_migration_durability_unavailable', 'backup_io_error', 'unsupported_query_version'],
  inspect_or_wait_job: ['online_export_already_running', 'backup_already_running'],
  refresh_or_backoff: ['online_export_scope_unavailable'],
  restart_migration: ['migration_restart_required'],
  refresh_state: ['migration_state_changed', 'schema_migration_predecessor_mismatch',
    'rename_index_failed', 'repository_replaced', 'transaction_aborted'],
  retry_after_catch_up: ['migration_residual_lag'],
  resolve_binding: ['replication_destination_bound'],
  quarantine_recovery: ['replication_destination_quarantined'],
  finish_pending_creation: ['pending_creation_barrier'],
  wait_for_transition: ['index_drain_in_progress', 'schema_migration_in_progress'],
  reconnect_and_reconcile: ['server_shutting_down'],
  reduce_result_size: ['result_too_large'],
  reconcile_migration: ['schema_migration_in_doubt', 'schema_migration_postcondition_failed'],
  correct_migration_set: ['schema_migration_checksum_mismatch', 'schema_migration_gap',
    'schema_migration_operation_deferred'],
  connect_to_primary: ['schema_migration_follower_read_only', 'read_only_replica',
    'online_backup_follower_read_only'],
  retry_with_backoff: ['server_busy', 'tx_handle_conflict', 'lock_timeout', 'cursor_id_conflict'],
  check_privileges: ['permission_denied'],
  sign_request: ['hmac_required', 'hmac_mismatch'],
  simplify_request: ['nesting_too_deep', 'gateway_op_disallowed'],
  correct_record: ['missing_required', 'type_mismatch', 'out_of_range', 'not_in_enum', 'wrong_length',
    'too_short', 'too_long', 'null_not_allowed', 'bad_format', 'compare_violation'],
  create_index: ['fk_requires_index', 'unique_requires_index'],
  rollback_and_restart: ['tx_rollback_only'],
};

const BY_CODE = new Map(Object.entries(ACTIONS)
  .flatMap(([action, codes]) => codes.map((code) => [code, action])));

/** Required recovery action for a fault code, if it names one. */
function faultCodeClientAction(code) {
  return BY_CODE.get(code);
}

module.exports = { faultCodeClientAction };
