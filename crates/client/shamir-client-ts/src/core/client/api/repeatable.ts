/**
 * Which requests may be repeated after a lost reply. Everything not listed is
 * a write: its outcome is unknown and it is never marked retryable. A refused
 * batch can leave writes behind as well.
 *
 * PLATFORM-AGNOSTIC.
 */

import type { FaultClientAction } from '../../support/errors.js';
import { BATCH_OP_VARIANTS } from '../../support/wire-dict/adapters/c4m/batch-op.js';

type Rec = Record<string, unknown>;

/** Reads and idempotent closes among the top-level requests. */
const REQUESTS: ReadonlySet<string> = new Set([
  'ping', 'wait_for_visibility', 'status', 'get_record', 'list_auth_keys', 'get_ddl_op_status',
  'cancel_cursor', 'tx_rollback', 'repl', 'open_rest_session', 'issue_rest_nonces',
]);

/** Reads and idempotent operations among the batch ops. */
const OPS: ReadonlySet<string> = new Set([
  'from', 'list', 'access_tree', 'describe_function', 'export_function', 'check_function',
  'describe_table', 'describe_repo', 'get_table_schema', 'get_buffer_config', 'list_validators',
  'changes_since', 'list_activity', 'list_shape_stats', 'backup_status',
  'export_status', 'list_publications', 'list_subscriptions', 'replication_status', 'list_journal_holds',
  'interner_dump', 'interner_touch', 'cancel_request', 'cancel_tx', 'cancel_cursor_admin',
  'read_log', 'read_audit', 'server_metrics',
]);

const OP_KEYS: ReadonlySet<string> = new Set(BATCH_OP_VARIANTS.map(([wire]) => wire));

function isRec(value: unknown): value is Rec {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function repeatableBatch(batch: unknown): boolean {
  if (!isRec(batch) || !isRec(batch['queries'])) return false;
  return Object.values(batch['queries']).every((entry) => isRec(entry) && repeatableEntry(entry));
}

function repeatableEntry(entry: Rec): boolean {
  if ('batch' in entry) return repeatableBatch(entry['batch']);
  if ('for_each' in entry) return repeatableBatch(entry['for_each']);
  if ('application_schema' in entry) return entry['operation'] !== 'apply_application_schema_migration';
  const ops = Object.keys(entry).filter((key) => OP_KEYS.has(key));
  return ops.length > 0 && ops.every((op) => OPS.has(op));
}

/** Ops on records; every other one is administrative and commits on its own. */
const DATA_OPS: ReadonlySet<string> = new Set([
  'from', 'insert_into', 'update', 'set', 'delete_from', 'call', 'batch', 'for_each', 'subscribe',
  'unsubscribe',
]);

/** Refusal codes the server gives only before any operation of a batch runs. */
const BEFORE_ANY_OP: ReadonlySet<string> = new Set([
  'unsupported_query_version', 'dictionary_mismatch', 'read_only_replica',
  'online_backup_follower_read_only', 'visibility_wait_invalid',
]);

/** The same, unless the batch holds a schema migration, which gives them itself. */
const BEFORE_ANY_OP_WITHOUT_MIGRATION: ReadonlySet<string> = new Set([
  'permission_denied', 'hmac_required', 'hmac_mismatch',
]);

/** Refusal codes also given after the operations ran. */
const AFTER_OPS: ReadonlySet<string> = new Set([
  'result_too_large', 'cancelled', 'wal_durability', 'schema_migration_in_doubt',
]);

const REPEATING_ACTIONS: ReadonlySet<FaultClientAction> = new Set<FaultClientAction>([
  'retry_with_backoff', 'refresh_or_backoff',
]);

function entriesOf(batch: unknown): Rec[] {
  if (!isRec(batch) || !isRec(batch['queries'])) return [];
  return Object.values(batch['queries']).filter(isRec);
}

/** Whether `test` holds for an entry of `batch` or of a body under it. */
function someEntry(batch: unknown, test: (entry: Rec) => boolean): boolean {
  return entriesOf(batch).some((entry) =>
    'batch' in entry ? someEntry(entry['batch'], test)
      : 'for_each' in entry ? someEntry(entry['for_each'], test)
        : test(entry));
}

/** Administrative writes commit on their own, transaction or not. */
function writesOutsideTransaction(entry: Rec): boolean {
  return !repeatableEntry(entry) && Object.keys(entry).some((key) => OP_KEYS.has(key) && !DATA_OPS.has(key));
}

/** Whether a refused batch leaves nothing of itself behind. */
function allOrNothing(batch: unknown): boolean {
  if (!isRec(batch)) return false;
  if (batch['transactional'] === true) return !someEntry(batch, writesOutsideTransaction);
  return singleOperation(batch, false);
}

/**
 * Whether `batch` is one operation that applies as a whole. Inside a
 * transaction a sub-batch's own `transactional` flag adds nothing.
 */
function singleOperation(batch: unknown, inTx: boolean): boolean {
  const entries = entriesOf(batch);
  const [only] = entries;
  if (entries.length !== 1 || only === undefined) return false;
  if ('batch' in only) return inTx ? singleOperation(only['batch'], true) : allOrNothing(only['batch']);
  return !['for_each', 'call', 'application_schema'].some((key) => key in only);
}

/** Whether a write may be behind the refusal `code` of `request`. */
function mayHaveWritten(request: Rec, code: string, reply: Rec): boolean {
  const inTx = request['op'] === 'tx_execute';
  const isBatch = inTx || request['op'] === 'execute';
  if (code.startsWith('unknown_fault(')) {
    if (request['op'] === 'tx_commit') return false;
    if (!isBatch) return !isRepeatable(request);
    if (isRepeatable(request)) return false;
    if (inTx && !someEntry(request['batch'], writesOutsideTransaction)) return false;
    return true;
  }
  if (!isBatch) return !isRepeatable(request) && AFTER_OPS.has(code);
  if (isRepeatable(request)) return false;
  const batch = request['batch'];
  // The data operations of a transaction only stage, its commit is a request of
  // its own; administrative writes commit at once.
  const administers = someEntry(batch, writesOutsideTransaction);
  if (inTx && !administers) return false;
  if (AFTER_OPS.has(code)) return true;
  if ((inTx ? singleOperation(batch, true) : allOrNothing(batch)) || BEFORE_ANY_OP.has(code)) return false;
  // Only the static scope check names the operation it refused.
  if (code === 'unknown_repo_scope' && Array.isArray(reply['op_trace'])) return false;
  const migrates = someEntry(batch, (entry) => 'application_schema' in entry);
  // Also given in turn to an administrative write.
  if (code === 'schema_migration_in_progress') return migrates || administers;
  return !(BEFORE_ANY_OP_WITHOUT_MIGRATION.has(code) && !migrates);
}

/**
 * `error`, the server's refusal of `request`, marked unknown where writes may
 * be behind it: a batch that is not transactional commits each operation on
 * its own, while a top-level non-repeatable write is unknown only for an
 * after-operations refusal. The Node package passes its own error class.
 */
export function refusedRequest(error: Error, request: object, reply: Rec): Error {
  const { code, clientAction } = error as { code?: unknown; clientAction?: FaultClientAction };
  if (typeof code !== 'string' || !mayHaveWritten(request as Rec, code, reply)) return error;
  return Object.assign(error, {
    unknownOutcome: true,
    retryable: false,
    ...(clientAction !== undefined && REPEATING_ACTIONS.has(clientAction) ? { clientAction: undefined } : {}),
  });
}

export function isRepeatable(req: Rec): boolean {
  const op = req['op'];
  if (typeof op !== 'string') return false;
  if (op === 'execute' || op === 'tx_execute') return repeatableBatch(req['batch']);
  return REQUESTS.has(op);
}
