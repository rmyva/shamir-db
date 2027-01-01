/**
 * The slot-qualified subscription grant union (tags 9/10) — strict byte
 * readers and the canonical writer (task #2030, lane 3).
 *
 * Wire rule (report 451 §2, frozen by the lane-1 Rust oracles
 * `crates/query/shamir-query-types/src/ops/subscription_wire/tests/`):
 * a one-entry map `{tag: payload}` at the designated result-value slot
 * ONLY — tag 9 `SubscribeGrant` `{0: subscription_grant:true,
 * 1: sources_count:u64, 2?: sub:u64, 3?: error:WireFault,
 * 4?: lineage_id:str, 5?: history_epoch:u64}` and tag 10
 * `UnsubscribeGrant` `{0: unsubscribe_grant:true, 1: sub_id:u64}`.
 * Field ids ride plain derived struct maps: unsigned keys in any legal
 * width, duplicates refused, unknown field refused (strict DTO), no
 * shortest-form requirement on input, trailing bytes refused.
 * A wider unsigned marker (e.g. `cc 00`) is ACCEPTED; a string-keyed
 * named grant lookalike, row data `{sub:7}` and tag 3 (forbidden reply
 * id) are all refused. Ids keep their original unsigned width: safe
 * number or bigint, never a lossy `Number` projection or the legacy
 * `as i64` cast.
 */

import { WireStrictError } from '../../../../primitives/errors.js';
import { wireFaultLabelFromCode, namesAnOperation } from '../../../../primitives/fault-codes.js';
import { MAX_SKIP_DEPTH, StrictReader } from '../../../../primitives/reader.js';
import { WireWriter } from '../../../../primitives/writer.js';
import { normalizeU64, type SubId } from './ids.js';
import type { WireDictAdapter } from '../../../adapter.js';

/** Result-value slot tag of `SubscribeGrant`. */
export const SUBSCRIBE_GRANT_TAG = 9;
/** Result-value slot tag of `UnsubscribeGrant`. */
export const UNSUBSCRIBE_GRANT_TAG = 10;

const U64_MAX = 0xffff_ffff_ffff_ffffn;

/** Field ids of the `SubscribeGrant` payload (declaration order). */
const GRANT_MARKER = 0;
const GRANT_SOURCES_COUNT = 1;
const GRANT_SUB = 2;
const GRANT_ERROR = 3;
const GRANT_LINEAGE_ID = 4;
const GRANT_HISTORY_EPOCH = 5;

/** Field ids of the `UnsubscribeGrant` payload (declaration order). */
const UNSUB_MARKER = 0;
const UNSUB_SUB_ID = 1;

function decodeError(message: string): WireStrictError {
  return new WireStrictError('decode', `subscription grant: ${message}`);
}

function unknownFaultNumber(label: string): bigint | undefined {
  const match = /^unknown_fault\((0|[1-9][0-9]*)\)$/.exec(label);
  if (match === null) return undefined;
  const code = BigInt(match[1]!);
  if (code > U64_MAX) return undefined;
  if (code <= BigInt(Number.MAX_SAFE_INTEGER) && wireFaultLabelFromCode(Number(code)) !== undefined) return undefined;
  return code;
}

function readU64Field(reader: StrictReader, what: string): bigint {
  const marker = reader.peekByte();
  if (marker === undefined || marker === 0xc0 || marker === 0xc2 || marker === 0xc3) {
    // A present nil/bool at a numeric field is a refusal, never a default.
    throw decodeError(`${what} must be an unsigned integer`);
  }
  const value = reader.readU64();
  if (value > U64_MAX) throw decodeError(`${what} exceeds u64`);
  return value;
}

/** One flat numeric `WireFault` (`wire/scalars/wire_fault.rs`): the code
 * (0..=59) plus optional context members; ids 1 and nested member-10
 * faults inside `faults` are forbidden. */
export interface GrantWireFault {
  /** Exact registered u64 fault code or a future `unknown_fault(N)` label. */
  readonly code: number | `unknown_fault(${string})`;
  readonly repo?: bigint;
  readonly path?: readonly (number | bigint)[];
  readonly opTrace?: readonly bigint[];
  readonly rowIndex?: bigint;
  readonly column?: bigint;
  readonly iterationIndex?: bigint;
  readonly grammarMember?: bigint;
  readonly numericLimit?: bigint;
  readonly faults?: readonly GrantWireFault[];
}

// `MAX_LEAF_FAULTS` (wire/scalars/wire_fault.rs 195): member 10 carries
// 1..=32 leaf faults, no more.
const MAX_LEAF_FAULTS = 32;
const MAX_FAULT_DEPTH = 1;

/** Numeric `WireFault` map with future codes retained on reply decoding. */
export function readWireFault(reader: StrictReader, depth: number, future = false): GrantWireFault {
  const count = reader.readMapHeader();
  const seen = new Set<bigint>();
  const fields = new Map<number, unknown>();
  let unknownCode = false;
  for (let i = 0; i < count; i += 1) {
    // Rust `UnsignedKey` visitor (wire/scalars/wire_fault.rs 150-300): only
    // unsigned markers are member keys; a complete signed/string/bin key is
    // the serde custom error — the `decode` class.
    const keyMarker = reader.peekByte();
    if (keyMarker === undefined) throw decodeError('MessagePack input ended early');
    if (!(keyMarker <= 0x7f || keyMarker === 0xcc || keyMarker === 0xcd || keyMarker === 0xce || keyMarker === 0xcf)) {
      reader.skipValue(MAX_SKIP_DEPTH, 'WireFault field id');
      throw decodeError('WireFault member key must use an unsigned integer');
    }
    const rawId = reader.readU64();
    const index = rawId <= 10n ? Number(rawId) : -1;
    const duplicateKey = index < 0 ? rawId : BigInt(index);
    if (seen.has(duplicateKey)) throw decodeError(`duplicate WireFault field id ${rawId}`);
    seen.add(duplicateKey);
    if (index === 1) throw decodeError(`WireFault has no field id ${rawId}`);
    if (index === 10 && depth >= MAX_FAULT_DEPTH && !unknownCode) throw decodeError('WireFault nesting exceeds one level');
    if (index < 0) {
      if (future) {
        reader.skipUnknownValue(MAX_SKIP_DEPTH, 'WireFault unknown member');
        continue;
      }
      throw decodeError(`WireFault has no field id ${rawId}`);
    }
    if (index === 0) {
      const code = readU64Field(reader, 'WireFault code');
      const label = code <= BigInt(Number.MAX_SAFE_INTEGER)
        ? wireFaultLabelFromCode(Number(code))
        : undefined;
      if (label === undefined && !future) throw decodeError(`${code} is not a registered fault code`);
      unknownCode = label === undefined;
      fields.set(0, label === undefined ? `unknown_fault(${code})` : Number(code));
      continue;
    }
    if (unknownCode && future) {
      reader.skipUnknownValue(MAX_SKIP_DEPTH, 'WireFault unknown member');
      continue;
    }
    if (unknownCode) throw decodeError('unknown fault code');
    if (index === 2 || index === 5 || index === 6 || index === 7 || index === 8 || index === 9) {
      fields.set(index, readU64Field(reader, `WireFault field ${index}`));
    } else if (index === 3 || index === 4) {
      const length = reader.readArrayHeader();
      if (index === 3 && length === 0) throw decodeError('fault path must not be empty');
      const items: bigint[] = [];
      for (let e = 0; e < length; e += 1) {
        const item = readU64Field(reader, `WireFault field ${index}`);
        if (index === 3 && item === 0n) throw decodeError('WireFault path field id must be nonzero');
        items.push(item);
      }
      fields.set(index, items);
    } else {
      const length = reader.readArrayHeader();
      if (length === 0) throw decodeError('leaf WireFault list must not be empty');
      if (length > MAX_LEAF_FAULTS) throw decodeError('invalid leaf fault count');
      const leaves: GrantWireFault[] = [];
      for (let e = 0; e < length; e += 1) leaves.push(readWireFault(reader, depth + 1, future));
      fields.set(index, leaves);
    }
  }
  if (!fields.has(0)) throw decodeError('WireFault requires field 0 (code)');
  const faultCode = fields.get(0) as GrantWireFault['code'];
  if (typeof faultCode === 'string') {
    if (!future) throw decodeError('unknown fault code');
    return { code: faultCode };
  }
  if (fields.has(3) && !fields.has(2)) throw decodeError('fault path requires repo scope');
  const hasTrace = fields.has(4);
  const hasColumn = fields.has(6);
  if (faultCode === 13 && (!hasTrace || !hasColumn)) {
    throw decodeError('ambiguous output requires op trace and column');
  }
  if (faultCode !== 13 && hasColumn) throw decodeError('column is only valid for ambiguous output');
  if (!namesAnOperation(faultCode) && hasTrace) {
    throw decodeError('op trace is only valid where the fault names an operation');
  }
  if (faultCode === 13 && fields.has(3)) throw decodeError('ambiguous output has no field path');
  return {
    code: faultCode,
    ...(fields.has(2) ? { repo: fields.get(2) as bigint } : {}),
    ...(fields.has(3) ? { path: fields.get(3) as bigint[] } : {}),
    ...(fields.has(4) ? { opTrace: fields.get(4) as bigint[] } : {}),
    ...(fields.has(5) ? { rowIndex: fields.get(5) as bigint } : {}),
    ...(fields.has(6) ? { column: fields.get(6) as bigint } : {}),
    ...(fields.has(7) ? { iterationIndex: fields.get(7) as bigint } : {}),
    ...(fields.has(8) ? { grammarMember: fields.get(8) as bigint } : {}),
    ...(fields.has(9) ? { numericLimit: fields.get(9) as bigint } : {}),
    ...(fields.has(10) ? { faults: fields.get(10) as GrantWireFault[] } : {}),
  };
}

/** Encode one numeric `WireFault` map (canonical order, absent members
 * skipped; validates like Rust `Serialize for WireFault`,
 * wire/scalars/wire_fault.rs 440-442). */
export function writeWireFault(writer: WireWriter, fault: GrantWireFault, depth: number): void {
  const code = typeof fault.code === 'number' ? BigInt(fault.code) : unknownFaultNumber(fault.code);
  if (code === undefined || (typeof fault.code === 'number' && wireFaultLabelFromCode(fault.code) === undefined)) {
    throw new TypeError('GrantWireFault requires a registered code or unknown_fault(N) label');
  }
  if (typeof fault.code === 'string') {
    if (unknownFaultNumber(fault.code) === undefined
      || Object.entries(fault).some(([key, item]) => key !== 'code' && item !== undefined)) {
      throw new TypeError('unknown fault cannot carry decoded context');
    }
  } else {
    if (fault.path !== undefined) {
      if (!Array.isArray(fault.path) || fault.path.length === 0) {
        throw new TypeError('fault path must not be empty');
      }
      if (fault.path.some((segment) => {
        if (typeof segment === 'bigint') return segment <= 0n;
        return typeof segment !== 'number' || !Number.isSafeInteger(segment) || segment <= 0;
      })) {
        throw new TypeError('WireFault path field id must be nonzero');
      }
      if (fault.repo === undefined) throw new TypeError('fault path requires repo scope');
    }
    if (fault.code === 13 && (fault.opTrace === undefined || fault.column === undefined)) {
      throw new TypeError('ambiguous output requires op trace and column');
    }
    if (fault.code !== 13 && fault.column !== undefined) {
      throw new TypeError('column is only valid for ambiguous output');
    }
    if (!namesAnOperation(fault.code) && fault.opTrace !== undefined) {
      throw new TypeError('op trace is only valid where the fault names an operation');
    }
    if (fault.code === 13 && fault.path !== undefined) {
      throw new TypeError('ambiguous output has no field path');
    }
    if (fault.faults !== undefined) {
      if (depth >= MAX_FAULT_DEPTH) throw new TypeError('WireFault nesting exceeds one level');
      if (!Array.isArray(fault.faults) || fault.faults.length === 0 || fault.faults.length > MAX_LEAF_FAULTS) {
        throw new TypeError('invalid leaf fault count');
      }
    }
  }
  const members: { id: number; write: () => void }[] = [];
  members.push({ id: 0, write: () => writer.writeUnsigned(code) });
  if (fault.repo !== undefined) members.push({ id: 2, write: () => writer.writeUnsigned(fault.repo!) });
  if (fault.path !== undefined) {
    members.push({ id: 3, write: () => {
      writer.writeArrayHeader(fault.path!.length);
      for (const item of fault.path!) writer.writeUnsigned(item);
    } });
  }
  if (fault.opTrace !== undefined) {
    members.push({ id: 4, write: () => {
      writer.writeArrayHeader(fault.opTrace!.length);
      for (const item of fault.opTrace!) writer.writeUnsigned(item);
    } });
  }
  if (fault.rowIndex !== undefined) members.push({ id: 5, write: () => writer.writeUnsigned(fault.rowIndex!) });
  if (fault.column !== undefined) members.push({ id: 6, write: () => writer.writeUnsigned(fault.column!) });
  if (fault.iterationIndex !== undefined) members.push({ id: 7, write: () => writer.writeUnsigned(fault.iterationIndex!) });
  if (fault.grammarMember !== undefined) members.push({ id: 8, write: () => writer.writeUnsigned(fault.grammarMember!) });
  if (fault.numericLimit !== undefined) members.push({ id: 9, write: () => writer.writeUnsigned(fault.numericLimit!) });
  if (fault.faults !== undefined) {
    members.push({ id: 10, write: () => {
      writer.writeArrayHeader(fault.faults!.length);
      for (const leaf of fault.faults!) writeWireFault(writer, leaf, depth + 1);
    } });
  }
  writer.writeMapHeader(members.length);
  for (const member of members) {
    writer.writeUnsigned(member.id);
    member.write();
  }
}

/** Typed grant includes the exact source count and optional repository identity. */
export interface SubscribeGrant {
  readonly subscriptionGrant: true;
  readonly sourcesCount: bigint;
  readonly sub?: SubId;
  readonly error?: GrantWireFault;
  /** Optional exact repository lineage identifier, omitted by older servers. */
  readonly lineageId?: string;
  /** Repository history epoch, kept as an exact bigint. */
  readonly historyEpoch?: bigint;
}

/** Typed unsubscribe grant: marker true plus the ORIGINAL unsigned id. */
export interface UnsubscribeGrant {
  readonly unsubscribeGrant: true;
  readonly subId: SubId;
}

/** The grant union at a designated value slot. */
export type SubscriptionResultValue =
  | { readonly tag: typeof SUBSCRIBE_GRANT_TAG; readonly grant: SubscribeGrant }
  | { readonly tag: typeof UNSUBSCRIBE_GRANT_TAG; readonly grant: UnsubscribeGrant };

/**
 * Read the payload map entry by entry (id, then its value) in wire
 * order; duplicates and unknown ids refused. Returns the parsed value
 * of every field id exactly once.
 */
function readPayloadEntries(
  reader: StrictReader,
  readField: (id: number) => unknown,
  maxId: number,
  what: string,
): Map<number, unknown> {
  const count = reader.readMapHeader();
  const fields = new Map<number, unknown>();
  for (let i = 0; i < count; i += 1) {
    const raw = reader.readIdentifier(`${what} field id`);
    if (typeof raw !== 'number' || raw < 0 || raw > maxId) {
      throw decodeError(`${what} has no field id ${raw}`);
    }
    if (fields.has(raw)) throw decodeError(`duplicate ${what} field id ${raw}`);
    fields.set(raw, readField(raw));
  }
  return fields;
}

/**
 * Strict decode of the grant union from one complete value-slot byte
 * span. Refuses everything the lane-1 refusal oracle refuses: wrong
 * tag, tag 3/record-only ids, two union entries, named lookalikes,
 * false marker, `sub` + `error` together, missing marker, signed or
 * imprecise ids, trailing bytes.
 */
export function decodeGrant(bytes: Uint8Array): SubscriptionResultValue {
  const reader = new StrictReader(bytes);
  const value = decodeGrantReader(reader);
  reader.finish();
  return value;
}

/** Reader-positioned grant decode (for the slot-aware batch readers). */
export function decodeGrantReader(reader: StrictReader): SubscriptionResultValue {
  const count = reader.readMapHeader();
  if (count !== 1) {
    throw decodeError(`grant union must be a one-entry map, got ${count} entries`);
  }
  const tag = reader.readIdentifier('grant union tag');
  if (typeof tag !== 'number') {
    throw decodeError(`grant union tag ${tag} exceeds the declared tag space`);
  }
  if (tag !== SUBSCRIBE_GRANT_TAG && tag !== UNSUBSCRIBE_GRANT_TAG) {
    throw decodeError(`${tag} is not a subscription grant tag`);
  }
  if (tag === SUBSCRIBE_GRANT_TAG) {
    const fields = readPayloadEntries(reader, (id) => {
      if (id === GRANT_MARKER) return reader.readBool();
      if (id === GRANT_SOURCES_COUNT) return readU64Field(reader, 'sources_count');
      if (id === GRANT_SUB) return readU64Field(reader, 'sub');
      if (id === GRANT_ERROR) return readWireFault(reader, 0, true);
      if (id === GRANT_LINEAGE_ID) return reader.readStr();
      return readU64Field(reader, 'history_epoch');
    }, GRANT_HISTORY_EPOCH, 'SubscribeGrant');
    if (!fields.has(GRANT_MARKER)) throw decodeError('SubscribeGrant requires field 0 (marker)');
    if (fields.has(GRANT_SUB) && fields.has(GRANT_ERROR)) {
      throw decodeError('SubscribeGrant must not carry both sub and error');
    }
    if (!fields.has(GRANT_SOURCES_COUNT)) {
      throw decodeError('SubscribeGrant requires field 1 (sources_count)');
    }
    if (!fields.has(GRANT_SUB) && !fields.has(GRANT_ERROR)) {
      // `SubscribeGrant::validate` (grant_tests.rs 52-55): a payload with
      // neither `sub` nor `error` is the `decode` class.
      throw decodeError('SubscribeGrant must carry either sub or error');
    }
    if (fields.get(GRANT_MARKER) !== true) {
      throw decodeError('subscription_grant must be true');
    }
    const sourcesCount = fields.get(GRANT_SOURCES_COUNT) as bigint;
    const rawSub = fields.get(GRANT_SUB);
    const error = fields.get(GRANT_ERROR) as GrantWireFault | undefined;
    const lineageId = fields.get(GRANT_LINEAGE_ID) as string | undefined;
    const historyEpoch = fields.get(GRANT_HISTORY_EPOCH) as bigint | undefined;
    if (error !== undefined && (lineageId !== undefined || historyEpoch !== undefined)) {
      throw decodeError('a refused grant cannot carry repository identity');
    }
    const sub = rawSub !== undefined ? normalizeU64(rawSub as bigint) : undefined;
    return {
      tag,
      grant: {
        subscriptionGrant: true,
        sourcesCount,
        ...(sub !== undefined ? { sub } : {}),
        ...(error !== undefined ? { error } : {}),
        ...(lineageId !== undefined ? { lineageId } : {}),
        ...(historyEpoch !== undefined ? { historyEpoch } : {}),
      },
    };
  }
  const fields = readPayloadEntries(reader, (id) => {
    if (id === UNSUB_MARKER) return reader.readBool();
    return readU64Field(reader, 'sub_id');
  }, UNSUB_SUB_ID, 'UnsubscribeGrant');
  if (fields.get(UNSUB_MARKER) !== true) throw decodeError('unsubscribe_grant must be true');
  const rawId = fields.get(UNSUB_SUB_ID);
  if (rawId === undefined) throw decodeError('UnsubscribeGrant requires field 1 (sub_id)');
  const subId = normalizeU64(rawId as bigint);
  return { tag, grant: { unsubscribeGrant: true, subId } };
}

/** Canonical encode (shortest unsigned forms, absent optionals omitted). */
export function encodeGrant(value: SubscriptionResultValue): Uint8Array {
  const writer = new WireWriter();
  if (value.tag === SUBSCRIBE_GRANT_TAG) {
    const g = value.grant;
    let emitted = 2;
    if (g.sub !== undefined) emitted += 1;
    if (g.error !== undefined) emitted += 1;
    if (g.lineageId !== undefined) emitted += 1;
    if (g.historyEpoch !== undefined) emitted += 1;
    if (g.error !== undefined && (g.lineageId !== undefined || g.historyEpoch !== undefined)) {
      throw new TypeError('a refused grant cannot carry repository identity');
    }
    writer.writeMapHeader(1);
    writer.writeUnsigned(SUBSCRIBE_GRANT_TAG);
    writer.writeMapHeader(emitted);
    writer.writeUnsigned(GRANT_MARKER);
    writer.writeBool(true);
    writer.writeUnsigned(GRANT_SOURCES_COUNT);
    writer.writeUnsigned(g.sourcesCount);
    if (g.sub !== undefined) {
      writer.writeUnsigned(GRANT_SUB);
      writer.writeUnsigned(g.sub);
    }
    if (g.error !== undefined) {
      writer.writeUnsigned(GRANT_ERROR);
      writeWireFault(writer, g.error, 0);
    }
    if (g.lineageId !== undefined) {
      writer.writeUnsigned(GRANT_LINEAGE_ID);
      writer.writeStr(g.lineageId);
    }
    if (g.historyEpoch !== undefined) {
      writer.writeUnsigned(GRANT_HISTORY_EPOCH);
      writer.writeUnsigned(g.historyEpoch);
    }
  } else {
    writer.writeMapHeader(1);
    writer.writeUnsigned(UNSUBSCRIBE_GRANT_TAG);
    writer.writeMapHeader(2);
    writer.writeUnsigned(UNSUB_MARKER);
    writer.writeBool(true);
    writer.writeUnsigned(UNSUB_SUB_ID);
    writer.writeUnsigned(value.grant.subId);
  }
  return writer.finish();
}

/** The `WireFault` adapter (SLICE_ADAPTERS key `WireFault`, `wire-fault`). */
export const WIRE_FAULT_ADAPTER: WireDictAdapter = {
  typeName: 'WireFault',

  read(reader: StrictReader, budget: number): unknown {
    if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
    return readWireFault(reader, 0);
  },

  write(writer: WireWriter, value: unknown, budget: number): void {
    if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
    writeWireFault(writer, value as GrantWireFault, 0);
  },
};
