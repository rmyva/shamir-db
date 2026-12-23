/**
 * The outer `SubscriptionPush` root (report 451 §2) — strict byte
 * reader and canonical writer. Push role classification belongs to the
 * Push role classification belongs to the session codec
 * (`src/session-wire/session.ts` — session frames:
 * `encodePushSessionFrame`/`decodeServerSessionFrame`), never to
 * a raw first-key sniff.
 *
 * Numeric wire rule: a map `{0: kind, 1: sub:u64, 2: seq:u64,
 * 3?: data:bin, 4?: gap_at:u64}`. Kinds are bare unsigned ids in
 * declaration order — Event 0, Gap 1, SlowConsumer 2, Ready 3,
 * Closed 4. Event requires the data bin and forbids the gap field;
 * Gap carries no data and an optional position (absent = unknown
 * position); the other kinds carry neither. Wider unsigned markers
 * are accepted on input (no shortest-form requirement); unknown
 * kinds, duplicate/signed/string field ids, positional arrays,
 * trailing bytes, nil optionals and per-kind field conflicts are
 * refused. Sub, seq and gap_at keep their exact u64 width
 * (safe number or bigint).
 */

import { WireStrictError } from '../../../../primitives/errors.js';
import { StrictReader } from '../../../../primitives/reader.js';
import { WireWriter } from '../../../../primitives/writer.js';
import { normalizeU64, type SubId } from './ids.js';

/** Push kind ids in declaration order (NOT chronology). */
export const PUSH_KIND_EVENT = 0;
export const PUSH_KIND_GAP = 1;
export const PUSH_KIND_SLOW_CONSUMER = 2;
export const PUSH_KIND_READY = 3;
export const PUSH_KIND_CLOSED = 4;

/** Field ids of the push root (declaration order). */
const FIELD_KIND = 0;
const FIELD_SUB = 1;
const FIELD_SEQ = 2;
const FIELD_DATA = 3;
const FIELD_GAP_AT = 4;

const U64_MAX = 0xffff_ffff_ffff_ffffn;

/**
 * One push-root field id: ONLY an unsigned marker decodes; every other
 * marker (signed, string, container) is the `decode` class, like every
 * other SubscriptionPush refusal (the shared vector rows pin the class).
 */
function readPushFieldId(reader: StrictReader): number {
  const marker = reader.peekByte();
  const unsigned = marker !== undefined
    && ((marker >= 0x00 && marker <= 0x7f) || marker === 0xcc || marker === 0xcd
      || marker === 0xce || marker === 0xcf);
  if (!unsigned) {
    throw decodeError('push field id must be an unsigned integer');
  }
  const id = reader.readIdentifier('push field id');
  if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0) {
    throw decodeError('push field id must be an unsigned integer');
  }
  return id;
}

/** The public push-kind names, mirroring the named envelope. */
export type PushKindName = 'event' | 'gap' | 'slow_consumer' | 'ready' | 'closed';

export function pushKindName(kind: number): PushKindName | undefined {
  if (kind === PUSH_KIND_EVENT) return 'event';
  if (kind === PUSH_KIND_GAP) return 'gap';
  if (kind === PUSH_KIND_SLOW_CONSUMER) return 'slow_consumer';
  if (kind === PUSH_KIND_READY) return 'ready';
  if (kind === PUSH_KIND_CLOSED) return 'closed';
  return undefined;
}

export function pushKindId(name: PushKindName): number {
  switch (name) {
    case 'event': return PUSH_KIND_EVENT;
    case 'gap': return PUSH_KIND_GAP;
    case 'slow_consumer': return PUSH_KIND_SLOW_CONSUMER;
    case 'ready': return PUSH_KIND_READY;
    case 'closed': return PUSH_KIND_CLOSED;
  }
}

/** One decoded numeric push root. */
export interface SubscriptionPush {
  readonly kind: PushKindName;
  readonly kindId: number;
  readonly sub: SubId;
  readonly seq: SubId;
  readonly data?: Uint8Array;
  readonly gapAt?: SubId;
}

function decodeError(message: string): WireStrictError {
  return new WireStrictError('decode', `subscription push: ${message}`);
}

function readU64Field(reader: StrictReader, what: string): bigint {
  const marker = reader.peekByte();
  if (marker === undefined || marker === 0xc0) {
    throw decodeError(`${what} must be an unsigned integer`);
  }
  const value = reader.readU64();
  if (value > U64_MAX) throw decodeError(`${what} exceeds u64`);
  return value;
}

/**
 * Strict decode of one complete outer push root. Every mandatory
 * refusal of report 451 §2 is enforced here.
 */
export function decodePush(bytes: Uint8Array): SubscriptionPush {
  const reader = new StrictReader(bytes);
  const push = decodePushReader(reader);
  reader.finish();
  return push;
}

/** Reader-positioned push decode (for the raw byte classifier). */
export function decodePushReader(reader: StrictReader): SubscriptionPush {
  const count = reader.readMapHeader();
  const seen = new Map<number, unknown>();
  for (let i = 0; i < count; i += 1) {
    const id = readPushFieldId(reader);
    if (id > FIELD_GAP_AT) {
      throw decodeError(`push root has no field id ${id}`);
    }
    if (seen.has(id)) throw decodeError(`duplicate push field id ${id}`);
    switch (id) {
      case FIELD_KIND:
        seen.set(id, readU64Field(reader, 'kind'));
        break;
      case FIELD_SUB:
        seen.set(id, readU64Field(reader, 'sub'));
        break;
      case FIELD_SEQ:
        seen.set(id, readU64Field(reader, 'seq'));
        break;
      case FIELD_DATA: {
        const marker = reader.peekByte();
        if (marker === undefined || marker === 0xc0) {
          throw decodeError('push data must be a bin, not nil');
        }
        seen.set(id, reader.readBin());
        break;
      }
      default:
        seen.set(id, readU64Field(reader, 'gap_at'));
        break;
    }
  }
  if (!seen.has(FIELD_KIND)) throw decodeError('push root requires field 0 (kind)');
  if (!seen.has(FIELD_SUB)) throw decodeError('push root requires field 1 (sub)');
  if (!seen.has(FIELD_SEQ)) throw decodeError('push root requires field 2 (seq)');
  const kindRaw = seen.get(FIELD_KIND) as bigint;
  if (kindRaw > 4n) throw decodeError(`unknown push kind ${kindRaw}`);
  const kindId = Number(kindRaw);
  const name = pushKindName(kindId);
  if (name === undefined) throw decodeError(`unknown push kind ${kindRaw}`);
  const data = seen.get(FIELD_DATA) as Uint8Array | undefined;
  const gapAtRaw = seen.get(FIELD_GAP_AT);
  const gapAt = gapAtRaw !== undefined ? normalizeU64(gapAtRaw as bigint) : undefined;
  if (kindId === PUSH_KIND_EVENT) {
    if (data === undefined) throw decodeError('Event push requires the data bin');
    if (gapAt !== undefined) throw decodeError('Event push must not carry a gap field');
  } else if (kindId === PUSH_KIND_GAP) {
    if (data !== undefined) throw decodeError('Gap push must not carry data');
  } else {
    if (data !== undefined) throw decodeError(`${name} push must not carry data`);
    if (gapAt !== undefined) throw decodeError(`${name} push must not carry a gap field`);
  }
  return {
    kind: name,
    kindId,
    sub: normalizeU64(seen.get(FIELD_SUB) as bigint),
    seq: normalizeU64(seen.get(FIELD_SEQ) as bigint),
    ...(data !== undefined ? { data } : {}),
    ...(gapAt !== undefined ? { gapAt } : {}),
  };
}

/** Canonical encode (shortest forms, absent optionals omitted). */
export function encodePush(push: SubscriptionPush): Uint8Array {
  let emitted = 3;
  if (push.data !== undefined) emitted += 1;
  if (push.gapAt !== undefined) emitted += 1;
  const writer = new WireWriter();
  writer.writeMapHeader(emitted);
  writer.writeUnsigned(FIELD_KIND);
  writer.writeUnsigned(pushKindId(push.kind));
  writer.writeUnsigned(FIELD_SUB);
  writer.writeUnsigned(push.sub);
  writer.writeUnsigned(FIELD_SEQ);
  writer.writeUnsigned(push.seq);
  if (push.data !== undefined) {
    writer.writeUnsigned(FIELD_DATA);
    writer.writeBin(push.data);
  }
  if (push.gapAt !== undefined) {
    writer.writeUnsigned(FIELD_GAP_AT);
    writer.writeUnsigned(push.gapAt);
  }
  return writer.finish();
}
