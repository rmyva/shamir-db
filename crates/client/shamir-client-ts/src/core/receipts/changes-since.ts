/**
 * Typed `changes_since` request + lossless decode of the server payload.
 *
 * PLATFORM-AGNOSTIC.
 */

import { Batch, changesSince as changesSinceOp } from '../builders/index.js';
import { position } from '../visibility/positions.js';
import type {
  ChangesSinceEvent,
  ChangesSinceRecordChange,
  ChangesSinceResult,
} from './types.js';

/** Journal bytes arrive in TWO wire forms: `key` as MessagePack bin
 * (decoded to Uint8Array by the framing layer) and the optional `value`
 * as an ARRAY OF BYTE INTEGERS (the server's `serde_opt_bytes_compat`
 * emits a transparent `Some` of a slice, which is a fixarray on the
 * wire). Both are normalized to Uint8Array. */
function asBytes(v: unknown): Uint8Array {
  if (v instanceof Uint8Array) return v;
  if (
    Array.isArray(v) &&
    v.every((b) => typeof b === 'number' && Number.isInteger(b) && b >= 0 && b <= 255)
  ) {
    return Uint8Array.from(v as number[]);
  }
  throw new Error('malformed changes_since bytes field');
}

/** One u64 position as it travels the `QueryValue` wire: `u64 <= i64::MAX`
 * arrives as an int (number/bigint); anything above as a uint64 (bigint),
 * or, from an earlier server, as the DECIMAL STRING of the digits (mirrored
 * by `u64_wire::deserialize`, `changes_since_response/u64_wire.rs`, whose
 * `visit_str` is Rust `parse::<u64>`: an optional leading `+`, ASCII
 * digits, no sign else, no whitespace). Lossless via bigint, range-checked
 * to the full u64 domain; any other string is the malformed-payload
 * failure, never a guess. */
function positionOnWire(v: unknown): bigint {
  if (typeof v === 'string') {
    if (!/^\+?[0-9]+$/.test(v)) throw new Error('malformed u64 position');
    const parsed = BigInt(v);
    if (parsed > 18446744073709551615n) throw new Error('malformed u64 position');
    return parsed;
  }
  return position(v);
}

function decodeChange(raw: unknown): ChangesSinceRecordChange {
  if (raw === null || typeof raw !== 'object') {
    throw new Error('malformed changes_since record change');
  }
  const change = raw as Record<string, unknown>;
  return {
    table: String(change.table),
    key: asBytes(change.key),
    op: change.op === 'Delete' ? 'Delete' : 'Put',
    value: change.value == null ? null : asBytes(change.value),
    ...(change.incarnation == null ? {} : { incarnation: asBytes(change.incarnation) }),
  };
}

function decodeEvent(raw: unknown): ChangesSinceEvent {
  if (raw === null || typeof raw !== 'object') {
    throw new Error('malformed changes_since event');
  }
  const event = raw as Record<string, unknown>;
  return {
    repo: String(event.repo),
    commit_version: positionOnWire(event.commit_version),
    tx_id: positionOnWire(event.tx_id),
    actor: event.actor,
    timestamp_ns: positionOnWire(event.timestamp_ns),
    changes: Array.isArray(event.changes) ? event.changes.map(decodeChange) : [],
  };
}

/** The reply ID of the typed changes-since record (the Rust
 * `ReplyTypeId::ChangesSinceResponse`). The wire-dict adapter now DECODES
 * ID 4 into exactly this envelope (`c4k/replies/changes-since-reply.ts`, task
 * #454); the member names are the declaration names the named projection
 * already uses, and the optional members (`gap_at` / `visible_through`)
 * normalize present-nil to the same `null` the named form decodes to. */
const CHANGES_SINCE_REPLY_KIND = 4;

/** Strict mode of the decoder: with `requireTyped`, a Direct numeric-slot
 * substitute — a plain member map without the typed reply envelope — is
 * the malformed-payload failure, never silently accepted. */
export interface DecodeChangesSinceOptions {
  readonly requireTyped?: boolean;
}

/** Decode the admin payload record (the server's msgpack round-trip of the
 * response map) into the typed result. Positions decode losslessly as
 * `bigint` via the framing decoder's `useBigInt64`. BOTH reply forms are
 * accepted: the legacy named record and the typed reply envelope, whose
 * `typedReply` marker must carry EXACTLY reply ID 4 — a wrong reply kind
 * (e.g. a migration status record offered here) is the malformed-payload
 * failure, never a guess. */
export function decodeChangesSince(
  payload: unknown,
  options: DecodeChangesSinceOptions = {},
): ChangesSinceResult {
  if (payload === null || typeof payload !== 'object' || Array.isArray(payload)) {
    throw new Error('malformed changes_since payload');
  }
  const p = payload as Record<string, unknown>;
  const marker = p['typedReply'];
  if (marker === undefined) {
    if (options.requireTyped === true) {
      throw new Error('malformed changes_since payload');
    }
  } else if (marker !== CHANGES_SINCE_REPLY_KIND) {
    throw new Error('malformed changes_since payload');
  }
  const lineage = p.lineage_id;
  if (lineage != null && (typeof lineage !== 'string' || !/^[0-9a-f]{32}$/.test(lineage))) {
    throw new Error('malformed changes_since lineage_id');
  }
  return {
    changes_since: positionOnWire(p.changes_since),
    events: Array.isArray(p.events) ? p.events.map(decodeEvent) : [],
    gap_at: p.gap_at == null ? null : positionOnWire(p.gap_at),
    visible_through: p.visible_through == null ? null : positionOnWire(p.visible_through),
    ...(lineage == null ? {} : { lineage_id: lineage }),
    ...(p.history_epoch == null ? {} : { history_epoch: positionOnWire(p.history_epoch) }),
  };
}

/** Execute a one-shot `changes_since` read built with the query builder
 * and return the typed result. `cursor` accepts `number | bigint`; values
 * above 2^53 must be passed as `bigint` to stay lossless on the
 * MessagePack path. Note: the server currently casts the sampled
 * positions through `i64`, so positions above `i64::MAX` are not
 * producible by the server today; the client decodes every u64 it DOES
 * send exactly (`bigint`). */
export async function requestChangesSince(
  client: { execute(db: string, batch: object): Promise<{ results: Record<string, { records: unknown[] }> }> },
  db: string,
  repo: string,
  cursor: number | bigint,
  limit?: number,
  incarnations?: boolean,
): Promise<ChangesSinceResult> {
  const op = changesSinceOp(cursor, { repo, limit, incarnations });
  const batch = Batch.create('changes_since').add('changes_since', op).build();
  const response = await client.execute(db, batch);
  const result = response.results['changes_since'];
  if (result === undefined || result.records.length === 0) {
    throw new Error("server returned no payload for the changes_since op (alias 'changes_since')");
  }
  return decodeChangesSince(result.records[0]);
}
