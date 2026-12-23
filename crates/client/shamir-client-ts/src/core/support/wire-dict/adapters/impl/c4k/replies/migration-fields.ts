/**
 * Member tables of the schema-migration replies 5/6/7
 * (`admin/types/schema_migration/protocol/{apply,plan,status}.rs`).
 */

import type { ReplyField } from '../typed-reply-shared.js';

/** `SchemaMigrationOperationKind` travels as its code 1..19 (serde `into = "u64"`). */
export const MIGRATION_OPERATION_KIND_NAMES: readonly string[] = [
  '', 'create_table', 'drop_table', 'rename_table', 'create_index', 'drop_index', 'rename_index',
  'set_table_schema', 'add_schema_rule', 'remove_schema_rule', 'create_function', 'drop_function',
  'rename_function', 'check_function', 'alter_function', 'create_validator', 'drop_validator',
  'rename_validator', 'bind_validator', 'unbind_validator',
];

/** `SchemaMigrationRecoveryAdvice` codes 0..4 (serde `into = "u64"`). */
export const MIGRATION_RECOVERY_ADVICE_NAMES: readonly string[] = [
  'resume_under_new_fence', 'reconcile', 'restore', 'unresolved_dependencies',
  'review_declared_dependencies',
];

const APPLY_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'protocol_version', kind: 'u16', req: true },
  { index: 1, wire: 'migration_id', kind: 'string', req: true },
  { index: 2, wire: 'ordinal', kind: 'u64', req: true },
  { index: 3, wire: 'checksum', kind: 'checksum', req: true },
  { index: 4, wire: 'status', kind: 'string', req: true },
  { index: 5, wire: 'applied_at_unix_micros', kind: 'u64', req: false },
  { index: 6, wire: 'fence_generation', kind: 'u64', req: false },
  { index: 7, wire: 'error', kind: 'optErrorSkip', req: false },
];

const METADATA_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'id', kind: 'string', req: true },
  { index: 1, wire: 'ordinal', kind: 'u64', req: true },
  { index: 2, wire: 'display_name', kind: 'string', req: true },
  { index: 3, wire: 'canonical_version', kind: 'u16', req: true },
];

const PREDECESSOR_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'migration_id', kind: 'string', req: false },
  { index: 1, wire: 'ordinal', kind: 'u64', req: true },
  { index: 2, wire: 'checksum', kind: 'checksum', req: true },
];

const PLANNED_OPERATION_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'operation_index', kind: 'u32', req: true },
  { index: 1, wire: 'operation_kind', kind: { bareNames: MIGRATION_OPERATION_KIND_NAMES }, req: true },
  { index: 2, wire: 'target', kind: 'string', req: true },
  { index: 3, wire: 'work_bound', kind: 'u64', req: false },
  { index: 4, wire: 'dependent_functions', kind: 'strVec', req: true, skipEmpty: true },
  { index: 5, wire: 'affected_database_registrations', kind: 'strVec', req: true, skipEmpty: true },
];

const PLAN_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'protocol_version', kind: 'u16', req: true },
  { index: 1, wire: 'migration', kind: { struct: METADATA_FIELDS }, req: true },
  { index: 2, wire: 'checksum', kind: 'checksum', req: true },
  { index: 3, wire: 'predecessor', kind: { struct: PREDECESSOR_FIELDS }, req: true },
  // No skip attribute: the golden writes the empty array (`04 90`).
  { index: 4, wire: 'operations', kind: { vec: PLANNED_OPERATION_FIELDS }, req: true },
  { index: 5, wire: 'total_work_bound', kind: 'u64', req: false },
  { index: 6, wire: 'warnings', kind: 'warningVec', req: true, skipEmpty: true },
  { index: 7, wire: 'recovery_summary', kind: { namesVec: MIGRATION_RECOVERY_ADVICE_NAMES }, req: false },
  { index: 8, wire: 'requires_server_wide_fence', kind: 'bool', req: false },
];

const TARGET_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'database_identity', kind: 'base58', req: true },
];

const IN_FLIGHT_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'migration_id', kind: 'string', req: true },
  { index: 1, wire: 'ordinal', kind: 'u64', req: true },
  { index: 2, wire: 'operation_index', kind: 'u32', req: false },
  { index: 3, wire: 'fence_generation', kind: 'u64', req: true },
  { index: 4, wire: 'status', kind: 'string', req: true },
  { index: 5, wire: 'in_doubt_reason', kind: 'optFault', req: false },
];

const APPLIED_ENTRY_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'id', kind: 'string', req: true },
  { index: 1, wire: 'ordinal', kind: 'u64', req: true },
  { index: 2, wire: 'checksum', kind: 'checksum', req: true },
];

// STATUS keys are the declaration indices of `SchemaMigrationStatusResult`
// (reply_family_drift_tests.rs STATUS_NUMERIC): the golden writes keys
// {0,1,3,5,8} — the skipped options 2/4/6 leave holes; key 7 is the bare
// `SchemaMigrationErrorCode` declaration index (skip-`Option`); the empty
// `applied` list also leaves a hole; key 5 carries the bare
// `checksum_validation` enum id.
const STATUS_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'protocol_version', kind: 'u16', req: true },
  { index: 1, wire: 'target', kind: { struct: TARGET_FIELDS }, req: true },
  { index: 2, wire: 'last_applied_id', kind: 'string', req: false },
  { index: 3, wire: 'last_applied_ordinal', kind: 'u64', req: true },
  { index: 4, wire: 'last_applied_checksum', kind: 'checksum', req: false },
  { index: 5, wire: 'checksum_validation', kind: 'enumChecksumValidation', req: true },
  { index: 6, wire: 'in_flight', kind: { struct: IN_FLIGHT_FIELDS }, req: false },
  { index: 7, wire: 'error', kind: 'optErrorSkip', req: false },
  { index: 8, wire: 'fence_generation', kind: 'u64', req: true },
  // `skip_serializing_if = Vec::is_empty`: absent decodes as the empty vec.
  { index: 9, wire: 'applied', kind: { vec: APPLIED_ENTRY_FIELDS }, req: true, skipEmpty: true },
];

export const MIGRATION_REPLY_FIELDS: Readonly<Record<number, readonly ReplyField[]>> = {
  5: APPLY_FIELDS,
  6: PLAN_FIELDS,
  7: STATUS_FIELDS,
};
