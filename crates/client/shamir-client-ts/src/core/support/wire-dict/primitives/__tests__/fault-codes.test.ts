import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import {
  MAX_WIRE_FAULT_CODE,
  WIRE_FAULT_CODE_INPUT_ALIASES,
  WIRE_FAULT_CODE_LABELS,
  wireFaultCodeFromLabel,
  wireFaultLabel,
  wireFaultLabelFromCode,
} from '../fault-codes.js';
import {
  FAULT_CODE_CLIENT_ACTION,
  FAULT_CODE_TEXT,
  faultCodeClientAction,
  isRetryableCode,
  RETRYABLE_ERROR_CODES,
} from '../../../errors.js';

describe('shared WireFaultCode label table', () => {
  it('matches the Rust WireFaultCode::label table', () => {
    const rustSource = readFileSync(new URL(
      '../../../../../../../../query/shamir-query-types/src/wire/scalars/wire_fault.rs',
      import.meta.url,
    ), 'utf8');
    const rustLabels = Array.from(
      rustSource.matchAll(/Self::\w+\s*=>\s*\{?\s*"([a-z0-9_]+)"/g),
      (match) => match[1]!,
    );
    expect(rustLabels).toHaveLength(112);
    expect(rustLabels).toEqual(WIRE_FAULT_CODE_LABELS);
    expect(WIRE_FAULT_CODE_LABELS.slice(34)).toEqual([
      'cursor_expired',
      'cursor_limit_exceeded',
      'cursor_page_too_large',
      'cursor_temporal_not_supported',
      'unknown_db',
      'unknown_repo',
      'unknown_table',
      'cursor_not_found',
      'not_found',
      'exists',
      'still_referenced',
      'online_export_not_found',
      'online_export_unavailable',
      'online_export_already_running',
      'online_export_scope_unavailable',
      'backup_already_running',
      'backup_unavailable',
      'migration_restart_required',
      'migration_state_changed',
      'migration_residual_lag',
      'replication_destination_bound',
      'replication_destination_quarantined',
      'pending_creation_barrier',
      'index_drain_in_progress',
      'server_shutting_down',
      'result_too_large',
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
    ]);
  });

  it('matches the Node wrapper FAULT_CODE_NAMES table', () => {
    const wrapperSource = readFileSync(new URL(
      '../../../../../../../../client/shamir-client-node/js/wrapper.js',
      import.meta.url,
    ), 'utf8');
    const block = /const FAULT_CODE_NAMES = \{([\s\S]*?)\};/.exec(wrapperSource);
    expect(block).not.toBeNull();
    const nodeNames = new Map<number, string>();
    for (const match of block![1]!.matchAll(/(\d+):\s*'([a-z0-9_]+)'/g)) {
      nodeNames.set(Number(match[1]), match[2]!);
    }
    expect(nodeNames.size).toBe(WIRE_FAULT_CODE_LABELS.length);
    for (let code = 0; code <= MAX_WIRE_FAULT_CODE; code += 1) {
      expect(nodeNames.get(code)).toBe(WIRE_FAULT_CODE_LABELS[code]);
    }
  });

  it('matches the Node addon fault_code table', () => {
    const addonSource = readFileSync(new URL(
      '../../../../../../../../client/shamir-client-node/src/lib.rs',
      import.meta.url,
    ), 'utf8');
    const addonLabels = Array.from(
      addonSource.matchAll(/"([a-z0-9_]+)"\s*=>\s*\{?\s*WireFaultCode::\w+/g),
      (match) => match[1]!,
    );
    expect(addonLabels).toEqual(WIRE_FAULT_CODE_LABELS);
  });

  it('keeps one retry table for the TS and Node clients', () => {
    const wrapperSource = readFileSync(new URL(
      '../../../../../../../../client/shamir-client-node/js/wrapper.js',
      import.meta.url,
    ), 'utf8');
    const nodeBlock = /const RETRYABLE_ERROR_CODES = new Set\(\[([\s\S]*?)\]\)/.exec(wrapperSource);
    expect(nodeBlock).not.toBeNull();
    const nodeRetryable = Array.from(nodeBlock![1]!.matchAll(/'([a-z0-9_]+)'/g), (match) => match[1]!);
    expect(nodeRetryable.sort()).toEqual([...RETRYABLE_ERROR_CODES].sort());

    expect(WIRE_FAULT_CODE_LABELS.filter((label) => isRetryableCode(label))).toEqual([
      'tx_conflict',
      'wal_retention_exceeded',
      'online_export_scope_unavailable',
      'migration_residual_lag',
      'index_drain_in_progress',
      'schema_migration_in_progress',
      'schema_migration_follower_read_only',
      'server_busy',
      'tx_handle_conflict',
      'lock_timeout',
      'read_only_replica',
      'online_backup_follower_read_only',
      'cursor_id_conflict',
    ]);
    // Every retryable entry is a code the wire can carry.
    for (const label of RETRYABLE_ERROR_CODES) {
      expect(WIRE_FAULT_CODE_LABELS).toContain(label);
    }
  });

  it('pins the maximum code and folds decoded numeric faults', () => {
    expect(MAX_WIRE_FAULT_CODE).toBe(112);
    expect(wireFaultLabel({ code: 34 })).toBe('cursor_expired');
    expect(wireFaultLabel({ code: 38 })).toBe('unknown_db');
    expect(wireFaultLabel({ code: 41 })).toBe('cursor_not_found');
    expect(wireFaultLabel({ code: 59 })).toBe('result_too_large');
    expect(wireFaultLabel({ code: 60 })).toBe('schema_migration_in_progress');
    expect(wireFaultLabel({ code: 70 })).toBe('server_busy');
    expect(wireFaultLabel({ code: 112 })).toBeUndefined();
    expect(wireFaultLabel('cursor_expired')).toBeUndefined();
    expect(wireFaultLabel(null)).toBeUndefined();
    expect(wireFaultLabel({ code: 1.5 })).toBeUndefined();
    expect(wireFaultLabelFromCode(59)).toBe('result_too_large');
    expect(wireFaultLabelFromCode(112)).toBeUndefined();
  });

  it.each([
    [38, 'unknown_db'],
    [39, 'unknown_repo'],
    [40, 'unknown_table'],
    [41, 'cursor_not_found'],
    [42, 'not_found'],
    [43, 'exists'],
    [44, 'still_referenced'],
    [45, 'online_export_not_found'],
    [46, 'online_export_unavailable'],
    [47, 'online_export_already_running'],
    [48, 'online_export_scope_unavailable'],
    [49, 'backup_already_running'],
    [50, 'backup_unavailable'],
    [51, 'migration_restart_required'],
    [52, 'migration_state_changed'],
    [53, 'migration_residual_lag'],
    [54, 'replication_destination_bound'],
    [55, 'replication_destination_quarantined'],
    [56, 'pending_creation_barrier'],
    [57, 'index_drain_in_progress'],
    [58, 'server_shutting_down'],
    [59, 'result_too_large'],
    [60, 'schema_migration_in_progress'],
    [61, 'schema_migration_in_doubt'],
    [62, 'schema_migration_checksum_mismatch'],
    [63, 'schema_migration_gap'],
    [64, 'schema_migration_predecessor_mismatch'],
    [65, 'schema_migration_follower_read_only'],
    [66, 'schema_migration_durability_unavailable'],
    [67, 'schema_migration_postcondition_failed'],
    [68, 'schema_migration_identity_mismatch'],
    [69, 'schema_migration_operation_deferred'],
    [70, 'server_busy'],
    [71, 'user_exists'],
    [72, 'tx_not_found'],
    [73, 'tx_too_large'],
    [74, 'tx_handle_conflict'],
    [75, 'timeout'],
    [76, 'lock_timeout'],
    [77, 'read_only_replica'],
    [78, 'online_backup_follower_read_only'],
    [79, 'permission_denied'],
    [80, 'hmac_required'],
    [81, 'hmac_mismatch'],
    [82, 'invalid_owner'],
    [83, 'backup_invalid_destination'],
    [84, 'backup_io_error'],
    [85, 'nesting_too_deep'],
    [86, 'missing_required'],
    [87, 'type_mismatch'],
    [88, 'out_of_range'],
    [89, 'not_in_enum'],
    [90, 'wrong_length'],
    [91, 'too_short'],
    [92, 'too_long'],
    [93, 'null_not_allowed'],
    [94, 'bad_format'],
    [95, 'compare_violation'],
    [96, 'fk_requires_index'],
    [97, 'unique_requires_index'],
    [98, 'rename_index_failed'],
    [99, 'cross_family_collision'],
    [100, 'repository_replaced'],
    [101, 'gateway_op_disallowed'],
    [102, 'invalid_username'],
    [103, 'tx_already_open'],
    [104, 'tx_wrong_db'],
    [105, 'tx_wrong_repo'],
    [106, 'unknown_repo_scope'],
    [107, 'buffer_config_no_effect'],
    [108, 'cursor_id_conflict'],
    [109, 'unsupported_query_version'],
    [110, 'transaction_aborted'],
    [111, 'tx_rollback_only'],
    [112, 'as_of_below_history_floor'],
  ] as const)('maps code %i to %s', (code, label) => {
    expect(WIRE_FAULT_CODE_LABELS[code]).toBe(label);
    expect(wireFaultLabelFromCode(code)).toBe(label);
    expect(wireFaultLabel({ code })).toBe(label);
    expect(wireFaultCodeFromLabel(label)).toBe(code);
  });

  it('maps legacy input aliases to their canonical labels', () => {
    expect(WIRE_FAULT_CODE_INPUT_ALIASES).toEqual({ already_exists: 'exists' });
    expect(wireFaultCodeFromLabel('already_exists')).toBe(43);
    expect(wireFaultCodeFromLabel('exists')).toBe(43);
    expect(wireFaultLabelFromCode(43)).toBe('exists');
    expect(wireFaultCodeFromLabel('unknown_code')).toBeUndefined();
  });

  it('covers text and client actions for every fault code', () => {
    for (const label of WIRE_FAULT_CODE_LABELS) {
      expect(typeof FAULT_CODE_TEXT[label]).toBe('string');
    }
    expect(Object.keys(FAULT_CODE_CLIENT_ACTION).sort()).toEqual(
      WIRE_FAULT_CODE_LABELS.slice(38).sort(),
    );
    expect(faultCodeClientAction('cursor_not_found')).toBe('discard_handle');
    expect(faultCodeClientAction('cursor_expired')).toBeUndefined();
    expect(FAULT_CODE_TEXT['cursor_not_found']).toBe('Cursor not found');
    expect(FAULT_CODE_TEXT['exists']).toBe('Already exists');
    expect(FAULT_CODE_TEXT['result_too_large']).toBe('Result too large');
  });
});
