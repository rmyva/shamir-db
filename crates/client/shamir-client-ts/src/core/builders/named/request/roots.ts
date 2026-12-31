/**
 * Builders of the requests a connected client makes itself, for a program that
 * has no connection. Cursors, point reads, login keys and the others have
 * theirs beside the operations (`createCursor`, `getRecord`, `listAuthKeys`).
 *
 * PLATFORM-AGNOSTIC.
 */

import { CURRENT_QUERY_LANG_VERSION } from '../../../protocol/scram.js';
import type { ReplRequest } from '../../../types/stream/replication.js';
import type { BatchRequest, IsolationLevel } from '../../../types/write/batch.js';
import type { VisibilityWait } from '../../../visibility/types.js';
import { Batch } from '../../write/batch.js';
import type {
  BatchBody,
  BodyBuilder,
  CreateScramUserRequest,
  ExecuteRequest,
  GetDdlOpStatusRequest,
  PingRequest,
  RootRequest,
  TxBeginRequest,
  TxCommitRequest,
  TxExecuteRequest,
  TxRollbackRequest,
  WaitForVisibilityRequest,
} from '../model.js';

const query_version = CURRENT_QUERY_LANG_VERSION;

function isBuilder(body: BatchBody | RootRequest): body is BodyBuilder {
  return typeof (body as Partial<BodyBuilder>).build === 'function';
}

/** Whether `request` is a whole request and not what runs as a batch. */
export function isRootRequest(request: BatchBody | RootRequest): request is RootRequest {
  return !isBuilder(request) && typeof (request as { op?: unknown }).op === 'string';
}

/** The batch of `body`; a single operation gets the alias `_`, as in `Query.ex`. */
function batchOf(body: BatchBody): BatchRequest {
  const built = isBuilder(body) ? body.build() : body;
  return 'queries' in built ? built : Batch.create().add('_', built).build();
}

/** The requests without a builder of their own, by the names of the client's methods. */
export const dbRequest = {
  ping: (): PingRequest => ({ op: 'ping' }),

  /** A batch on `db`; `toNamedRequest(body, { db })` is the short form. */
  execute: (db: string, body: BatchBody): ExecuteRequest =>
    ({ op: 'execute', query_version, db, batch: batchOf(body) }),

  txBegin: (db: string, repo = 'main', isolation?: IsolationLevel): TxBeginRequest => ({
    op: 'tx_begin', query_version, db, repo, ...(isolation === undefined ? {} : { isolation }),
  }),

  txExecute: (db: string, txHandle: number | bigint, body: BatchBody): TxExecuteRequest =>
    ({ op: 'tx_execute', query_version, db, tx_handle: txHandle, batch: batchOf(body) }),

  txCommit: (db: string, txHandle: number | bigint, visibilityWait?: VisibilityWait): TxCommitRequest => ({
    op: 'tx_commit',
    query_version,
    db,
    tx_handle: txHandle,
    ...(visibilityWait === undefined ? {} : { visibility_wait: visibilityWait }),
  }),

  txRollback: (db: string, txHandle: number | bigint): TxRollbackRequest =>
    ({ op: 'tx_rollback', db, tx_handle: txHandle }),

  waitForVisibility: (
    db: string,
    repo: string,
    version: number | bigint,
    wait: VisibilityWait,
  ): WaitForVisibilityRequest =>
    ({ op: 'wait_for_visibility', query_version, db, repo, version, visibility_wait: wait }),

  getDdlOpStatus: (db: string, repo: string, table: string, opId: string): GetDdlOpStatusRequest =>
    ({ op: 'get_ddl_op_status', db, repo, table, op_id: opId }),

  /** Runs only when it is confirmed. */
  createScramUser: (name: string, password: string, roles: string[] = []): CreateScramUserRequest =>
    ({ op: 'create_scram_user', name, password, roles }),

  /** `replHello` or `replPull` as a request. */
  repl: (request: ReplRequest): { op: 'repl' } & ReplRequest => ({ op: 'repl', ...request }),
};
