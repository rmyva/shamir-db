/**
 * Shared numeric `WireFaultCode` label table — TS mirror of
 * `crates/query/shamir-query-types/src/wire/scalars/wire_fault.rs`
 * `WireFaultCode::label`, indexed by wire code.
 */

/** Stable snake-case labels indexed by wire code; retired codes have no label. */
export const WIRE_FAULT_CODE_LABELS: readonly (string | undefined)[] = Object.freeze([
  'invalid_request', 'unknown_field_id', 'dictionary_mismatch', 'access_denied',
  'interner_quota_exceeded', 'bad_slot', 'validation', 'unique_violation',
  'fk_violation', 'unsupported_operation', 'internal', 'conflicting_binding',
  'missing_binding', 'ambiguous_output', 'wal_durability', 'tx_conflict',
  'version_conflict', 'wal_requires_reopen', 'wal_outcome_unknown',
  'wal_retention_exceeded', 'commit_admission_refused', 'cancelled',
  undefined, // reserved code 22
  'call_in_tx_not_supported', 'unbound_param', 'tx_expired',
  'skip_aborted', 'as_of_future_version', 'as_of_reopen_required',
  'visibility_future_version', 'visibility_wait_invalid',
  'write_committed_visibility_pending', 'resync_required',
  'as_of_visibility_timeout', 'cursor_expired', 'cursor_limit_exceeded',
  'cursor_page_too_large', 'cursor_temporal_not_supported',
  'unknown_db', 'unknown_repo', 'unknown_table', 'cursor_not_found',
  'not_found', 'exists', 'still_referenced',
  'online_export_not_found', 'online_export_unavailable',
  'online_export_already_running', 'online_export_scope_unavailable',
  'backup_already_running', 'backup_unavailable',
  undefined, undefined, undefined, // reserved codes 51–53
  'replication_destination_bound',
  'replication_destination_quarantined', 'pending_creation_barrier',
  'index_drain_in_progress', 'server_shutting_down', 'result_too_large',
  'schema_migration_in_progress',
  'schema_migration_in_doubt',
  'schema_migration_checksum_mismatch',
  'schema_migration_gap',
  'schema_migration_predecessor_mismatch',
  'schema_migration_follower_read_only',
  'schema_migration_durability_unavailable',
  'schema_migration_postcondition_failed',
  'schema_migration_identity_mismatch',
  'schema_migration_operation_deferred',
  'server_busy',
  'user_exists',
  'tx_not_found',
  'tx_too_large',
  'tx_handle_conflict',
  'timeout',
  'lock_timeout',
  'read_only_replica',
  'online_backup_follower_read_only',
  'permission_denied',
  'hmac_required',
  'hmac_mismatch',
  'invalid_owner',
  'backup_invalid_destination',
  'backup_io_error',
  'nesting_too_deep',
  'missing_required',
  'type_mismatch',
  'out_of_range',
  'not_in_enum',
  'wrong_length',
  'too_short',
  'too_long',
  'null_not_allowed',
  'bad_format',
  'compare_violation',
  'fk_requires_index',
  'unique_requires_index',
  'rename_index_failed',
  'cross_family_collision',
  'repository_replaced',
  'gateway_op_disallowed',
  'invalid_username',
  'tx_already_open',
  'tx_wrong_db',
  'tx_wrong_repo',
  'unknown_repo_scope',
  'buffer_config_no_effect',
  'cursor_id_conflict',
  'unsupported_query_version',
  'transaction_aborted',
  'tx_rollback_only',
  'as_of_below_history_floor',
  'table_rename_in_progress',
]);

/** Highest registered fault code. */
export const MAX_WIRE_FAULT_CODE = WIRE_FAULT_CODE_LABELS.length - 1;

/** Whether member 4 (`op_trace`) may name the refused operation: the
 * ambiguous output, and the operation whose repository has no scope. */
export function namesAnOperation(code: number): boolean {
  return code === 13 || code === 106;
}

/** Label for a numeric fault code; undefined outside the table or for a non-integer. */
export function wireFaultLabelFromCode(code: number): string | undefined {
  if (!Number.isInteger(code) || code < 0 || code > MAX_WIRE_FAULT_CODE) return undefined;
  return WIRE_FAULT_CODE_LABELS[code];
}

/** Fold a decoded numeric `WireFault` (`{ code }`) to its stable label. */
export function wireFaultLabel(fault: unknown): string | undefined {
  if (typeof fault !== 'object' || fault === null) return undefined;
  const code = (fault as { code?: unknown }).code;
  if (typeof code === 'number') return wireFaultLabelFromCode(code);
  if (typeof code !== 'string') return undefined;
  const match = /^unknown_fault\((0|[1-9][0-9]*)\)$/.exec(code);
  if (match === null) return undefined;
  const numeric = BigInt(match[1]!);
  if (numeric > 0xffff_ffff_ffff_ffffn) return undefined;
  if (numeric <= BigInt(Number.MAX_SAFE_INTEGER) && wireFaultLabelFromCode(Number(numeric)) !== undefined) {
    return undefined;
  }
  return code;
}

/** Legacy input labels accepted where a fault label is an input; outward labels stay canonical. */
export const WIRE_FAULT_CODE_INPUT_ALIASES: Readonly<Record<string, string>> = Object.freeze({
  already_exists: 'exists',
});

/** Canonical or legacy-alias label -> numeric wire code; undefined when unknown. */
export function wireFaultCodeFromLabel(label: string): number | undefined {
  const canonical = WIRE_FAULT_CODE_INPUT_ALIASES[label] ?? label;
  const code = WIRE_FAULT_CODE_LABELS.indexOf(canonical);
  return code < 0 ? undefined : code;
}
