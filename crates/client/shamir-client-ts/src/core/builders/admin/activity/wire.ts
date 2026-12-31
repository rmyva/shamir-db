import { CURRENT_QUERY_LANG_VERSION } from '../../../protocol/scram.js';
import type { BatchRequest } from '../../../types/write/batch.js';
import { Batch } from '../../write/batch.js';
import type { ListActivityOp, ListActivityRequest } from './model.js';
import type {
  ReadAuditOp,
  ReadAuditRequest,
  ReadLogOp,
  ReadLogRequest,
  ServerMetricsOp,
  ServerMetricsRequest,
} from '../../../types/access/observe.js';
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

// ── the server's own log, audit log and metrics (superuser) ─────────

type Check = (value: unknown, name: string) => void;

/** The server refuses a longer text filter. */
const MAX_FILTER_BYTES = 1024;
const U64_MAX = 0xffff_ffff_ffff_ffffn;

const text: Check = (value, name) => {
  if (typeof value !== 'string') throw new TypeError(`${name} must be a string`);
};

const filterText: Check = (value, name) => {
  text(value, name);
  if (new TextEncoder().encode(value as string).length > MAX_FILTER_BYTES) {
    throw new RangeError(`${name} must hold at most ${MAX_FILTER_BYTES} bytes`);
  }
};

const oneOf = (names: readonly string[]): Check => (value, name) => {
  if (!names.includes(value as string)) throw new TypeError(`${name} must be one of ${names.join(', ')}`);
};

const timeNs: Check = (value, name) => {
  if (typeof value !== 'number' && typeof value !== 'bigint') {
    throw new TypeError(`${name} must be a number or a bigint`);
  }
  const exact = typeof value === 'bigint' || Number.isSafeInteger(value);
  if (!exact || value < 0 || value > U64_MAX) {
    throw new RangeError(`${name} must be nanoseconds since the Unix epoch, a bigint beyond 2^53`);
  }
};

/** The server refuses 0 and takes a number above its maximum for that one. */
const pageLimit: Check = (value, name) => {
  if (typeof value !== 'number') throw new TypeError(`${name} must be a number`);
  if (!Number.isInteger(value) || value < 1 || value > 0xffffffff) {
    throw new RangeError(`${name} must be an integer from 1 to 4294967295`);
  }
};

const TIMES = { from_time_ns: timeNs, through_time_ns: timeNs };

const READ_LOG = {
  source: oneOf(['ring', 'file']),
  min_level: oneOf(['trace', 'debug', 'info', 'warn', 'error']),
  target_prefix: filterText,
  substring: filterText,
  ...TIMES,
  limit: pageLimit,
  continuation: text,
} satisfies Record<keyof ReadLogRequest, Check>;

const READ_AUDIT = {
  ...TIMES,
  user: filterText,
  event: filterText,
  result: filterText,
  limit: pageLimit,
  continuation: text,
} satisfies Record<keyof ReadAuditRequest, Check>;

const SERVER_METRICS = {
  name_prefix: filterText,
  limit: pageLimit,
} satisfies Record<keyof ServerMetricsRequest, Check>;

/** The members `request` gives, each checked. An unknown one is refused: a filter would be lost. */
function checked<T extends object>(op: string, request: T, checks: Readonly<Record<string, Check>>): T {
  if (request === null || typeof request !== 'object' || Array.isArray(request)) {
    throw new TypeError(`expected a ${op} request object`);
  }
  const given: Record<string, unknown> = {};
  for (const [name, value] of Object.entries(request)) {
    const check = Object.hasOwn(checks, name) ? checks[name] : undefined;
    if (check === undefined) throw new TypeError(`${op} has no member ${name}`);
    if (value === undefined) continue;
    check(value, `${op} ${name}`);
    given[name] = value;
  }
  return given as unknown as T;
}

/** One page of the server log, from memory or from the log file. */
export function readLog(request: ReadLogRequest = {}): ReadLogOp {
  return { read_log: true, ...checked('read_log', request, READ_LOG) };
}

/** One page of the audit log, newest first. The server writes a record about it. */
export function readAudit(request: ReadAuditRequest = {}): ReadAuditOp {
  return { read_audit: true, ...checked('read_audit', request, READ_AUDIT) };
}

/** The current metrics of the server. */
export function serverMetrics(request: ServerMetricsRequest = {}): ServerMetricsOp {
  return { server_metrics: true, ...checked('server_metrics', request, SERVER_METRICS) };
}
