import type { TransactionInfo } from '../types/write/batch.js';
import { CURRENT_QUERY_LANG_VERSION } from '../protocol/scram.js';
import { normalizeWait, validateTransactionVisibility } from './positions.js';
import type { VisibilityWait } from './types.js';

/** The stable snake-case labels of `WireFaultCode` 0..=26 (wire_fault.rs `label`). */
const WIRE_FAULT_LABELS: readonly string[] = Object.freeze([
  'invalid_request', 'unknown_field_id', 'dictionary_mismatch', 'access_denied',
  'interner_quota_exceeded', 'bad_slot', 'validation', 'unique_violation',
  'fk_violation', 'unsupported_operation', 'internal', 'conflicting_binding',
  'missing_binding', 'ambiguous_output', 'wal_durability', 'tx_conflict',
  'version_conflict', 'wal_requires_reopen', 'wal_outcome_unknown',
  'wal_retention_exceeded', 'commit_admission_refused', 'cancelled',
  'table_migrating', 'call_in_tx_not_supported', 'unbound_param', 'tx_expired',
  'skip_aborted',
]);

/** Fold a decoded numeric `WireFault` (`{ code }`) to its stable label. */
function faultLabel(fault: unknown): string | undefined {
  if (typeof fault !== 'object' || fault === null) return undefined;
  const code = (fault as { code?: unknown }).code;
  if (typeof code !== 'number' || !Number.isInteger(code) || code < 0 || code >= WIRE_FAULT_LABELS.length) {
    return undefined;
  }
  return WIRE_FAULT_LABELS[code];
}

/** A single attempt; transport uncertainty is not a committed/pending receipt. */
export async function commitTransaction(
  send: (request: object) => Promise<Record<string, unknown>>,
  db: string,
  txHandle: number,
  wait?: VisibilityWait,
): Promise<TransactionInfo> {
  const visibilityWait = wait === undefined ? undefined : normalizeWait(wait);
  let response: Record<string, unknown>;
  try {
    response = await send({
      op: 'tx_commit', query_version: CURRENT_QUERY_LANG_VERSION, db, tx_handle: txHandle,
      ...(visibilityWait === undefined ? {} : { visibility_wait: visibilityWait }),
    });
  } catch (error) {
    if (error instanceof Error && 'phase' in error && error.phase === 'request') {
      Object.assign(error, { retryable: false, acknowledgement: 'unknown' });
    }
    throw error;
  }
  if (response.kind !== 'tx_committed' || response.transaction === undefined) {
    throw new Error(`unexpected DbResponse kind for tx_commit: ${response.kind}`);
  }
  const transaction = response.transaction as TransactionInfo;
  // The wire `reason`/`error` members are numeric `WireFault` maps; fold to
  // the stable label the public TransactionInfo surface has always carried.
  const reasonLabel = faultLabel(transaction.reason);
  if (reasonLabel !== undefined) transaction.reason = reasonLabel;
  const errorLabel = faultLabel(transaction.error);
  if (errorLabel !== undefined) transaction.error = errorLabel;
  validateTransactionVisibility(transaction);
  return transaction;
}
