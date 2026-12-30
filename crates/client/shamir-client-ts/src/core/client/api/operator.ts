/**
 * The operator calls of a session: cancellation, shape statistics, operator
 * status, the server's log, audit log and metrics, point read, replication
 * pull, journal holds, online backup and logical export.
 *
 * PLATFORM-AGNOSTIC.
 */

import { CURRENT_QUERY_LANG_VERSION } from '../../protocol/scram.js';
import { Batch } from '../../builders/write/batch.js';
import { getRecord as getRecordRequest, operatorStatus as statusRequest } from '../../builders/admin/admin.js';
import { cancelJournalHold, listJournalHolds } from '../../builders/stream/replication.js';
import type { BatchOpInput, BatchResponse } from '../../types/write/batch.js';
import type { WireValue } from '../../types/write/write.js';
import type { ReadAuditReply, ReadLogReply, ServerMetricsReply } from '../../types/access/observe.js';
import type { JournalHold, ReplRequest, ReplResponse } from '../../types/stream/replication.js';
import type {
  BackupStatusReceipt,
  CancelBackupReceipt,
  CancelOutcome,
  ExportCancelReceipt,
  ExportStartReceipt,
  ExportStatusReceipt,
  OperatorStatus,
  ShapeStatsPage,
  StartBackupReceipt,
} from '../../types/access/operator.js';

type Rec = Record<string, unknown>;

/** One round-trip of the session. */
export type Send = (req: object) => Promise<Rec>;

function expectKind(reply: Rec, kind: string): Rec {
  if (reply['kind'] !== kind) {
    throw new Error(`unexpected DbResponse kind: ${String(reply['kind'])}, expected ${kind}`);
  }
  return reply;
}

/** Send `op` as the sole operation of a standalone nontransactional batch. */
function sendOp(send: Send, db: string, op: BatchOpInput): Promise<Rec> {
  return send({
    op: 'execute',
    query_version: CURRENT_QUERY_LANG_VERSION,
    db,
    batch: Batch.create().add('op', op).build(),
  });
}

export async function cancelWork(send: Send, db: string, op: BatchOpInput): Promise<CancelOutcome> {
  return expectKind(await sendOp(send, db, op), 'cancel_outcome')['outcome'] as CancelOutcome;
}

export async function listShapeStats(send: Send, db: string, op: BatchOpInput): Promise<ShapeStatsPage> {
  return expectKind(await sendOp(send, db, op), 'shape_stats_page')['page'] as ShapeStatsPage;
}

export async function resetShapeStats(send: Send, db: string, op: BatchOpInput): Promise<void> {
  expectKind(await sendOp(send, db, op), 'shape_stats_reset');
}

/**
 * A reply whose members stand beside its kind. The kind is dropped in place: a
 * copy would lose the mark of the members that stay `bigint`.
 */
async function ownReply(send: Send, db: string, op: BatchOpInput, kind: string): Promise<Rec> {
  const reply = expectKind(await sendOp(send, db, op), kind);
  delete reply['kind'];
  return reply;
}

export async function readLog(send: Send, db: string, op: BatchOpInput): Promise<ReadLogReply> {
  return await ownReply(send, db, op, 'read_log') as unknown as ReadLogReply;
}

export async function readAudit(send: Send, db: string, op: BatchOpInput): Promise<ReadAuditReply> {
  return await ownReply(send, db, op, 'read_audit') as unknown as ReadAuditReply;
}

export async function serverMetrics(send: Send, db: string, op: BatchOpInput): Promise<ServerMetricsReply> {
  return await ownReply(send, db, op, 'server_metrics') as unknown as ServerMetricsReply;
}

/** The one typed record an admin op answers with. */
async function receipt(send: Send, db: string, op: BatchOpInput): Promise<Rec> {
  const reply = expectKind(await sendOp(send, db, op), 'batch');
  const record = (reply['response'] as BatchResponse).results['op']?.records[0];
  if (record === undefined) throw new Error('the server returned no receipt for the operation');
  return record;
}

/** A backup receipt is `{op_kind, payload}`. */
export async function backupReceipt<K extends 'start' | 'status' | 'cancel'>(
  send: Send,
  db: string,
  op: BatchOpInput,
  kind: K,
): Promise<K extends 'start' ? StartBackupReceipt : K extends 'status' ? BackupStatusReceipt : CancelBackupReceipt> {
  const record = await receipt(send, db, op);
  if (record['op_kind'] !== kind) {
    throw new Error(`expected the ${kind} backup receipt, got ${String(record['op_kind'])}`);
  }
  return record['payload'] as never;
}

/** An export receipt is a typed reply: 0 start, 1 status, 2 cancel. */
async function exportReceipt(send: Send, db: string, op: BatchOpInput, replyId: number): Promise<Rec> {
  const record: Rec = await receipt(send, db, op);
  const { typedReply, ...members } = record;
  if (typedReply !== replyId) {
    throw new Error(`expected export receipt ${replyId}, got ${String(typedReply)}`);
  }
  return members;
}

export async function exportStarted(send: Send, db: string, op: BatchOpInput): Promise<ExportStartReceipt> {
  return await exportReceipt(send, db, op, 0) as unknown as ExportStartReceipt;
}

export async function exportState(send: Send, db: string, op: BatchOpInput): Promise<ExportStatusReceipt> {
  return await exportReceipt(send, db, op, 1) as unknown as ExportStatusReceipt;
}

export async function exportCancelled(send: Send, db: string, op: BatchOpInput): Promise<ExportCancelReceipt> {
  return await exportReceipt(send, db, op, 2) as unknown as ExportCancelReceipt;
}

export async function operatorStatus(send: Send): Promise<OperatorStatus> {
  return expectKind(await send(statusRequest()), 'status')['status'] as OperatorStatus;
}

export async function getRecord(
  send: Send,
  db: string,
  repo: string,
  table: string,
  key: string | Uint8Array,
): Promise<Record<string, WireValue>> {
  const reply = await send(getRecordRequest(db, repo, table, key));
  return expectKind(reply, 'record')['record'] as Record<string, WireValue>;
}

export async function repl(send: Send, request: ReplRequest): Promise<ReplResponse> {
  const { kind: _kind, ...response } = expectKind(await send({ op: 'repl', ...request }), 'repl');
  return response as unknown as ReplResponse;
}

export async function listHolds(send: Send, db: string, repo: string): Promise<JournalHold[]> {
  return (await receipt(send, db, listJournalHolds(repo)))['journal_holds'] as JournalHold[];
}

export async function cancelHold(send: Send, db: string, repo: string, id: string): Promise<void> {
  await receipt(send, db, cancelJournalHold(repo, id));
}
