import { DB_RESPONSE_IDS } from '../../../support/wire-dict/ids/generated/ids.gen.js';
import { ActivityProtocolError } from './error.js';
import type { ActivityPage, ActivityRequestState, ActivityRow } from './model.js';

const REQUEST_STATES: ReadonlySet<unknown> = new Set<ActivityRequestState>([
  'running', 'done', 'committing', 'cancelled', 'waiting_lock', 'waiting_visibility', 'waiting_budget',
]);

/**
 * The wire variant id of the Rust `ActivityPage` root variant
 * (`DbResponse::ActivityPage`) from the generated response table.
 */
const ACTIVITY_PAGE_VARIANT_ID = Object.values(DB_RESPONSE_IDS)
  .find((entry) => entry.rust === 'ActivityPage')?.id;

/**
 * True when a numeric reply body's root variant id is
 * `DbResponse::ActivityPage` (a bare unsigned unit id, or the FIRST unsigned
 * key of the root map — the same grammar `isNumericReplyBody` pins). Used to
 * classify a body the root decoder refuses BEFORE `decodeActivityPage` ever
 * runs: the root variant is ActivityPage but its wire payload is malformed
 * (`shape_mismatch`), distinct from a non-ActivityPage / unparseable body
 * (`unexpected_response`).
 */
export function isActivityPageWire(bytes: Uint8Array): boolean {
  if (ACTIVITY_PAGE_VARIANT_ID === undefined || bytes.length < 2) return false;
  const first = bytes[0] as number;
  let id: number | undefined;
  if (first <= 0x7f) {
    id = first;
  } else if (first >= 0x80 && first <= 0x8f) {
    id = bytes[1];
  } else if (first === 0xde && bytes.length > 3) {
    id = bytes[3];
  } else if (first === 0xdf && bytes.length > 5) {
    id = bytes[5];
  }
  return id === ACTIVITY_PAGE_VARIANT_ID;
}

function mismatch(field: string): never {
  throw new ActivityProtocolError('shape_mismatch', `invalid activity ${field}`);
}

function isRecord(value: unknown): value is Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false;
  const prototype: unknown = Object.getPrototypeOf(value);
  return prototype === Object.prototype || prototype === null;
}

function record(value: unknown, field: string): Record<string, unknown> {
  if (!isRecord(value)) mismatch(field);
  return value;
}

function own(record: Record<string, unknown>, field: string): unknown {
  return Object.hasOwn(record, field) ? record[field] : undefined;
}

function text(value: unknown, field: string): string {
  if (typeof value !== 'string') mismatch(field);
  return value;
}

function u64(value: unknown, field: string): bigint {
  if (typeof value === 'number' && Number.isSafeInteger(value) && value >= 0) return BigInt(value);
  if (typeof value === 'bigint' && value >= 0n && value <= 0xffffffffffffffffn) return value;
  return mismatch(field);
}

function count(value: unknown, field: string): number {
  const integer = u64(value, field);
  if (integer > BigInt(Number.MAX_SAFE_INTEGER)) mismatch(field);
  return Number(integer);
}

function decodeRow(value: unknown): ActivityRow {
  const row = record(value, 'row');
  const kind = own(row, 'kind');
  switch (kind) {
    case 'session':
      return {
        kind,
        session_handle: u64(own(row, 'session_handle'), 'session_handle'),
        user: text(own(row, 'user'), 'user'),
        transport: text(own(row, 'transport'), 'transport'),
        created_at_ns: u64(own(row, 'created_at_ns'), 'created_at_ns'),
        idle_ns: u64(own(row, 'idle_ns'), 'idle_ns'),
        open_transactions: count(own(row, 'open_transactions'), 'open_transactions'),
        open_cursors: count(own(row, 'open_cursors'), 'open_cursors'),
      };
    case 'request': {
      const state = own(row, 'state');
      if (!REQUEST_STATES.has(state)) mismatch('request state');
      const result: ActivityRow = {
        kind,
        request_exec_id: u64(own(row, 'request_exec_id'), 'request_exec_id'),
        user: text(own(row, 'user'), 'user'),
        db: text(own(row, 'db'), 'db'),
        op_kind: text(own(row, 'op_kind'), 'op_kind'),
        state: state as ActivityRequestState,
        elapsed_ns: u64(own(row, 'elapsed_ns'), 'elapsed_ns'),
      };
      if (Object.hasOwn(row, 'session_handle')) result.session_handle = u64(row.session_handle, 'session_handle');
      return result;
    }
    case 'transaction': {
      const state = own(row, 'state');
      if (state !== 'active' && state !== 'awaiting_commit' && state !== 'expired_pending_reap') mismatch('transaction state');
      return {
        kind,
        tx_handle: u64(own(row, 'tx_handle'), 'tx_handle'),
        session_handle: u64(own(row, 'session_handle'), 'session_handle'),
        user: text(own(row, 'user'), 'user'),
        state,
        idle_ns: u64(own(row, 'idle_ns'), 'idle_ns'),
      };
    }
    case 'cursor':
      return {
        kind,
        cursor_id: u64(own(row, 'cursor_id'), 'cursor_id'),
        session_handle: u64(own(row, 'session_handle'), 'session_handle'),
        user: text(own(row, 'user'), 'user'),
        table: text(own(row, 'table'), 'table'),
        pinned_version: u64(own(row, 'pinned_version'), 'pinned_version'),
        open_ns: u64(own(row, 'open_ns'), 'open_ns'),
      };
    default:
      return mismatch('row kind');
  }
}

export function decodeActivityPage(page: unknown): ActivityPage {
  const source = record(page, 'page');
  const rows = own(source, 'rows');
  if (!Array.isArray(rows)) mismatch('rows');
  const result: ActivityPage = { rows: [] };
  for (const row of rows) result.rows.push(decodeRow(row));
  if (Object.hasOwn(source, 'continuation')) result.continuation = text(source.continuation, 'continuation');
  return result;
}
