import type { ShamirClient } from '../client/client.js';
import { Tx } from '../client/db.js';
import { assertCommitted } from './commit.js';
import { validateTransactionVisibility } from './positions.js';
import type { TransactionOptions, TransactionResult } from './types.js';
import type { TransactionInfo } from '../types/write/batch.js';

/** A single runTransaction commit refusal: it leaves the staged write set unapplied. */
const KNOWN_PRECOMMIT_REFUSALS = new Set(['tx_not_found', 'access_denied', 'tx_wrong_db']);

/**
 * Commit attempts consume the handle; unknown acknowledgement never triggers rollback/replay.
 * A refusal known to precede this transaction's single commit attempt leaves
 * the handle open, so it is rolled back.
 */
export async function runTransaction<T>(
  client: ShamirClient,
  db: string,
  fn: (tx: Tx) => Promise<T>,
  opts?: TransactionOptions,
): Promise<TransactionResult<T>> {
  const opened = await client.txBegin(db, opts?.repo ?? 'main', opts?.isolation);
  let commitAttempted = false;
  try {
    const value = await fn(new Tx(client, db, opened.tx_handle));
    commitAttempted = true;
    let transaction: TransactionInfo;
    try {
      transaction = await client.txCommit(db, opened.tx_handle, opts?.visibilityWait);
    } catch (error) {
      // These checks are known to precede this single commit attempt. Only a
      // rejected request leaves the handle open; an answered aborted receipt
      // has already consumed it, even when its reason has the same code.
      const code = (error as { code?: unknown; transaction?: unknown } | null)?.code;
      const answered = error !== null && typeof error === 'object' && 'transaction' in error;
      if (!answered && typeof code === 'string'
        && (code === 'tx_rollback_only' || KNOWN_PRECOMMIT_REFUSALS.has(code))) {
        commitAttempted = false;
        if (KNOWN_PRECOMMIT_REFUSALS.has(code)) Object.assign(error as object, { unknownOutcome: false });
      }
      throw error;
    }
    validateTransactionVisibility(transaction);
    assertCommitted(transaction);
    const visibility = transaction.visibility;
    if (visibility === undefined) throw new Error('missing committed visibility');
    if (visibility.state === 'pending') {
      return { status: 'committed', state: 'pending', value, transaction, visibility };
    }
    return { status: 'committed', state: 'visible', value, transaction, visibility };
  } finally {
    if (!commitAttempted) await client.txRollback(db, opened.tx_handle).catch(() => {});
  }
}
