import type { ShamirClient } from '../client/client.js';
import { Tx } from '../client/db.js';
import { assertCommitted } from './commit.js';
import { validateTransactionVisibility } from './positions.js';
import type { TransactionOptions, TransactionResult } from './types.js';

/**
 * Commit attempts consume the handle; unknown acknowledgement never triggers rollback/replay.
 * A `tx_rollback_only` refusal leaves the handle open, so it is rolled back.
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
    const transaction = await client.txCommit(db, opened.tx_handle, opts?.visibilityWait);
    validateTransactionVisibility(transaction);
    assertCommitted(transaction);
    const visibility = transaction.visibility;
    if (visibility === undefined) throw new Error('missing committed visibility');
    if (visibility.state === 'pending') {
      return { status: 'committed', state: 'pending', value, transaction, visibility };
    }
    return { status: 'committed', state: 'visible', value, transaction, visibility };
  } catch (error) {
    // By code: the Node package throws its own `ShamirDbError` class.
    if ((error as { code?: unknown } | null)?.code === 'tx_rollback_only') commitAttempted = false;
    throw error;
  } finally {
    if (!commitAttempted) await client.txRollback(db, opened.tx_handle).catch(() => {});
  }
}
