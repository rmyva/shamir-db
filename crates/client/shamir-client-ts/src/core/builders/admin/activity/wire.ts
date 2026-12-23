import { CURRENT_QUERY_LANG_VERSION } from '../../../protocol/scram.js';
import type { BatchRequest } from '../../../types/write/batch.js';
import { Batch } from '../../write/batch.js';
import type { ListActivityOp, ListActivityRequest } from './model.js';
import type {
  CancelCursorAdminOp,
  CancelRequestOp,
  CancelTxOp,
  ListShapeStatsOp,
  ResetShapeStatsOp,
  ShapeStatsRequest,
} from '../../../types/access/operator.js';

export function listActivity(request: ListActivityRequest): ListActivityOp {
  if (request === null || typeof request !== 'object' || Array.isArray(request)) {
    throw new TypeError('expected a list activity request object');
  }
  const { scope, kind, limit, continuation } = request;
  if (scope !== 'all' && scope !== 'own') throw new TypeError('invalid activity scope');
  if (kind !== 'sessions' && kind !== 'requests' && kind !== 'transactions' && kind !== 'cursors' && kind !== 'all') {
    throw new TypeError('invalid activity kind');
  }

  const op: ListActivityOp = { list_activity: true, scope, kind };
  if (limit !== undefined) {
    if (typeof limit !== 'number') throw new TypeError('activity limit must be a number');
    if (!Number.isInteger(limit) || limit < 0 || limit > 0xffffffff) {
      throw new RangeError('activity limit must be a u32');
    }
    op.limit = limit;
  }
  if (continuation !== undefined) {
    if (typeof continuation !== 'string') throw new TypeError('activity continuation must be a string');
    op.continuation = continuation;
  }
  return op;
}

export function activityRequest(db: string, request: ListActivityRequest): {
  op: 'execute';
  query_version: number;
  db: string;
  batch: BatchRequest;
} {
  return {
    op: 'execute',
    query_version: CURRENT_QUERY_LANG_VERSION,
    db,
    batch: Batch.create().add('list_activity', listActivity(request)).build(),
  };
}

// Each op below is the sole operation of a standalone nontransactional batch.

/** Cancel an in-flight batch by the request id the activity view shows. */
export function cancelRequest(requestId: number | bigint): CancelRequestOp {
  return { cancel_request: requestId };
}

/** Cancel an open interactive transaction by its activity-view handle. */
export function cancelTx(txHandle: number | bigint): CancelTxOp {
  return { cancel_tx: txHandle };
}

/** Cancel another session's result cursor. */
export function cancelCursorAdmin(cursorId: number | bigint): CancelCursorAdminOp {
  return { cancel_cursor_admin: cursorId };
}

/** Per-shape execution statistics of one repository. */
export function listShapeStats(request: ShapeStatsRequest): ListShapeStatsOp {
  const op: ListShapeStatsOp = { list_shape_stats: true, repo: request.repo };
  if (request.limit !== undefined) op.limit = request.limit;
  return op;
}

/** Wipe the shape statistics of one repository. */
export function resetShapeStats(repo: string): ResetShapeStatsOp {
  return { reset_shape_stats: true, repo };
}
