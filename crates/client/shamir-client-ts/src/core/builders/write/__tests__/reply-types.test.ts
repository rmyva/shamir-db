/**
 * The declared reply types against what the decoder returns. `npm run
 * typecheck` is what fails when a declaration drifts.
 */

import { describe, it, expect } from 'vitest';
import type {
  DdlOpStatus as NodeDdlOpStatus,
  PushData as NodePushData,
  TransactionInfo as NodeTransactionInfo,
  TxOpened as NodeTxOpened,
  VisibilityState as NodeVisibilityState,
} from '../../../../../../shamir-client-node/js/wrapper.js';
import type { TxOpened } from '../../../client/api/internals.js';
import type {
  SubscriptionKeyRecord,
  SubscriptionRecord,
} from '../../../support/wire-dict/adapters/impl/c4k/subscription/data.js';
import { numericResponseEnvelope } from '../../../support/wire-dict/__tests__/numeric-envelope.js';
import { encodeDbResponse } from '../../../support/wire-dict/root/response.js';
import { openFakeSessionClient, waitFor } from '../../../../__tests__/connection/session-wire/session-peer.js';
import type { ExplainPlan } from '../../../types/read/query.js';
import type {
  BatchResponse,
  DdlOpStatus,
  PaginationInfo,
  QueryStats,
  TransactionInfo,
} from '../../../types/write/batch.js';

type Same<A, B> = [A] extends [B] ? ([B] extends [A] ? true : false) : false;
type Int = number | bigint;

const DECLARED: [
  Same<QueryStats['records_scanned' | 'records_returned' | 'execution_time_us'], Int>,
  Same<Required<PaginationInfo>['total_count' | 'total_pages' | 'current_page' | 'page_size'], Int>,
  Same<Required<ExplainPlan>['estimated_rows'], Int>,
  Same<BatchResponse['execution_time_us'], Int>,
  Same<TransactionInfo['tx_id'], bigint>,
  Same<Required<TransactionInfo>['abort_code'], number>,
  Same<DdlOpStatus, NodeDdlOpStatus>,
  Same<NodeTransactionInfo['tx_id'], bigint>,
  Same<Required<NodeTransactionInfo>['abort_code'], number>,
  Same<Required<TransactionInfo>['snapshot_version' | 'commit_version'], bigint>,
  Same<Required<NodeTransactionInfo>['snapshot_version' | 'commit_version'], bigint>,
  Same<TxOpened['snapshot_version'], bigint>,
  Same<NodeTxOpened['snapshot_version'], bigint>,
  Same<TxOpened['idle_timeout_secs'], bigint | undefined>,
  Same<TxOpened['lifetime_secs'], bigint | undefined>,
  Same<NodeTxOpened['idle_timeout_secs'], bigint | undefined>,
  Same<NodeTxOpened['lifetime_secs'], bigint | undefined>,
  Same<(SubscriptionRecord | SubscriptionKeyRecord)['commitVersion'], bigint>,
  Same<Extract<NodePushData, { variant: 'records' | 'keys' }>['commitVersion'], bigint>,
  Same<Extract<NodeVisibilityState, { state: 'pending' }>['visible_through' | 'blocking_version'], bigint>,
] = [true, true, true, true, true, true, true, true, true, true, true, true, true, true, true, true, true, true, true, true];

const OP_ID = '8DfbjXLth7APvt3qQPgtf';
const ABOVE_SAFE = 9007199254740993n;

/** What `getDdlOpStatus` returns for a reply carrying `status` in wire form. */
async function decoded(status: object): Promise<DdlOpStatus | null> {
  const session = await openFakeSessionClient({ requestTimeoutMs: 0 });
  const pending = session.client.getDdlOpStatus('db', 'main', 't', OP_ID);
  await waitFor(() => session.requestFrames().length >= 1);
  const { requestId } = session.requestFrames()[0]!.envelope;
  session.socket.pushFrame(
    numericResponseEnvelope(requestId, encodeDbResponse({ kind: 'ddl_op_status', status })),
  );
  return pending;
}

describe('declared reply types', () => {
  it('cover integers above 2^53', () => {
    expect(DECLARED).not.toContain(false);
  });

  it('name a running DDL operation as it decodes', async () => {
    const running: DdlOpStatus = { op_id: OP_ID, kind: 'other', state: 'in_progress' };
    expect(await decoded({ op_id: OP_ID, kind: 'other', state: 'in_progress' })).toEqual(running);
  });

  it('name a finished DDL operation as it decodes', async () => {
    const finished: DdlOpStatus = {
      op_id: OP_ID,
      kind: { drop_hash_index: { index_name: 'by_name' } },
      state: { succeeded: { completed_at: 7 } },
    };
    expect(await decoded({
      op_id: OP_ID,
      kind: { variant: 'drop_hash_index', index_name: 'by_name' },
      state: { variant: 'succeeded', completed_at: 7 },
    })).toEqual(finished);
  });

  it('name a recovered DDL operation with a bigint time', async () => {
    const recovered: DdlOpStatus = {
      op_id: OP_ID,
      kind: { rename_index2: { old_name: 'a', new_name: 'b' } },
      state: { succeeded_via_crash_recovery: { completed_at_restart: ABOVE_SAFE } },
    };
    expect(await decoded({
      op_id: OP_ID,
      kind: { variant: 'rename_index2', old_name: 'a', new_name: 'b' },
      state: { variant: 'succeeded_via_crash_recovery', completed_at_restart: ABOVE_SAFE },
    })).toEqual(recovered);
  });
});
