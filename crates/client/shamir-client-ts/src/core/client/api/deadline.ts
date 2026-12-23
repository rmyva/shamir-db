/**
 * How long a request waits for its reply.
 *
 * The server runs a long operation — an index build, a schema activation, a
 * migration, a purge — to completion whatever the batch's time limit says.
 * Unless the caller set a deadline, a request carrying one has none; every
 * other request has the default. The same rule as `is_long_operation` of the
 * Rust SDK.
 *
 * PLATFORM-AGNOSTIC.
 */

import { DEFAULT_REQUEST_TIMEOUT_MS } from '../../types/connection.js';

type Rec = Record<string, unknown>;

const LONG_OPS: readonly string[] = [
  'create_index', 'rename_index', 'rename_table', 'set_table_schema', 'add_schema_rule',
  'remove_schema_rule', 'start_migration', 'commit_migration', 'purge_history',
  'create_function', 'alter_function', 'check_function', 'create_validator',
];

function isRec(value: unknown): value is Rec {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function longBatch(batch: unknown): boolean {
  if (!isRec(batch) || !isRec(batch['queries'])) return false;
  return Object.values(batch['queries']).some((entry) => isRec(entry) && longEntry(entry));
}

function longEntry(entry: Rec): boolean {
  if ('batch' in entry) return longBatch(entry['batch']);
  if ('for_each' in entry) return longBatch(entry['for_each']);
  if ('application_schema' in entry) return entry['operation'] === 'apply_application_schema_migration';
  return LONG_OPS.some((op) => op in entry);
}

/** Whether `req` carries an operation that gets no default deadline. */
export function isLongRequest(req: object): boolean {
  const { op, batch } = req as Rec;
  return (op === 'execute' || op === 'tx_execute') && longBatch(batch);
}

/** The deadline of `req` in ms, `0` for none; `configured` always wins. */
export function requestDeadline(configured: number | undefined, req: object): number {
  return configured ?? (isLongRequest(req) ? 0 : DEFAULT_REQUEST_TIMEOUT_MS);
}
