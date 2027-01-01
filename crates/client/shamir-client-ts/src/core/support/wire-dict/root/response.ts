import { DB_RESPONSE_IDS, DB_RESPONSE_PAYLOAD_ENUMS, DB_RESPONSE_PAYLOAD_FIELDS } from '../ids/generated/ids.gen.js';
import {
  decodeRootValue,
  encodeRootValue,
  type RootPayloadFieldTables,
  type RootVariantTable,
} from './common.js';
import {
  type RootPayloadEncoders,
  type RootPayloadReaders,
  payloadEncodersFromTables,
  payloadEnumEncodersFromTables,
  payloadEnumReadersFromTables,
  payloadReadersFromTables,
} from './payload.js';
import { SLICE_CODEC } from './nested.js';
import { SLICE_DEPTH_BUDGET, StrictReader } from '../primitives/reader.js';
import { WireStrictError } from '../primitives/errors.js';
import {
  namesAnOperation,
  WIRE_FAULT_CODE_LABELS as FAULT_CODE_LABELS,
  wireFaultCodeFromLabel,
} from '../primitives/fault-codes.js';
import type { WireWriter } from '../primitives/writer.js';

// ---------------------------------------------------------------------------
// WireFault (numeric round: DbResponse::Error payload). The payload is the
// fault itself, not a map around it
// (`DB_RESPONSE_PAYLOAD_FIELDS['error']` names the type):
// `WireFault` (wire/scalars/wire_fault.rs) is a keyed map with numeric member
// slots — 0 code (a fault code), 1 FORBIDDEN, 2 repo, 3 path, 4 op_trace,
// 5 row_index, 6 column, 7 iteration_index, 8 grammar_member, 9 numeric_limit,
// 10 faults (leaf faults, top level only). Every malformed frame is the
// `decode` class (signed markers included); duplicate/unknown/forbidden
// members and the one-level nesting bound are refused.
// ---------------------------------------------------------------------------

const MAX_LEAF_FAULTS = 32;
const FAULT_MEMBERS = ['code', 'repo', 'path', 'op_trace', 'row_index', 'column', 'iteration_index', 'grammar_member', 'numeric_limit', 'faults'] as const;
/** Wire member slot -> named-form key (member 1 is forbidden on the wire). */
const FAULT_MEMBER_SLOTS: Readonly<Record<number, string>> = Object.freeze({
  0: 'code', 2: 'repo', 3: 'path', 4: 'op_trace', 5: 'row_index',
  6: 'column', 7: 'iteration_index', 8: 'grammar_member', 9: 'numeric_limit',
  10: 'faults',
});

function decodeFail(message: string): never {
  throw new WireStrictError('decode', message);
}

function shapeFail(message: string): never {
  throw new WireStrictError('invalid-shape', message);
}

/** Rust `deserialize_u64` provenance: any unsigned marker, nothing else; a
 * rejected marker was already fully parsed, so its class is `decode`. */
function readFaultUnsigned(reader: StrictReader, what: string): number | bigint {
  try {
    return reader.readIdentifier(what);
  } catch (error) {
    if (error instanceof WireStrictError && error.kind === 'invalid-identifier') {
      decodeFail(`${what} must use an unsigned MessagePack integer`);
    }
    throw error;
  }
}

function faultSmall(value: number | bigint): number {
  const code = typeof value === 'bigint' ? Number(value) : value;
  if (typeof code !== 'number' || !Number.isInteger(code) || code < 0) {
    decodeFail('WireFault member is outside the supported range');
  }
  return code;
}

function readFaultCode(reader: StrictReader, future: boolean): string {
  const raw = readFaultUnsigned(reader, 'WireFault code');
  const code = typeof raw === 'bigint' ? raw : BigInt(raw);
  const label = code <= BigInt(Number.MAX_SAFE_INTEGER)
    ? FAULT_CODE_LABELS[Number(code)]
    : undefined;
  if (label !== undefined) return label;
  if (future) return `unknown_fault(${code})`;
  decodeFail('unknown fault code');
}

function unknownFaultNumber(label: string): bigint | undefined {
  const match = /^unknown_fault\((0|[1-9][0-9]*)\)$/.exec(label);
  if (match === null) return undefined;
  const number = BigInt(match[1]!);
  if (number > 0xffff_ffff_ffff_ffffn) return undefined;
  if (number <= BigInt(Number.MAX_SAFE_INTEGER) && FAULT_CODE_LABELS[Number(number)] !== undefined) return undefined;
  return number;
}

function readFieldId(reader: StrictReader): number | bigint {
  const value = readFaultUnsigned(reader, 'WireFault path field id');
  if (value === 0 || value === 0n) decodeFail('WireFault path field id must be nonzero');
  return value;
}

type FaultValue = Record<string, unknown>;

/** The member loop shared by the top-level and leaf fault readers; `leaf`
 * forbids member 10 exactly like Rust's `LeafFault` visitor. */
function readFaultMembers(reader: StrictReader, leaf: boolean, future = false): FaultValue {
  let count: number;
  try {
    count = reader.readStructHeader();
  } catch (error) {
    // Rust `deserialize_map`: an array or scalar header is an invalid type,
    // which the wire codec maps to `decode` (positional frames included).
    if (error instanceof WireStrictError && (error.kind === 'positional-struct' || error.kind === 'invalid-shape')) {
      decodeFail('WireFault must be a keyed map');
    }
    throw error;
  }
  const seen = new Set<bigint>();
  const members = new Map<number, unknown>();
  for (let i = 0; i < count; i += 1) {
    const raw = readFaultUnsigned(reader, 'WireFault member key');
    const rawId = typeof raw === 'bigint' ? raw : BigInt(raw);
    const index = rawId <= 10n ? Number(rawId) : -1;
    const duplicateKey = index < 0 ? rawId : BigInt(index);
    if (seen.has(duplicateKey)) decodeFail(`duplicate WireFault member ${rawId}`);
    seen.add(duplicateKey);
    if (index === 1) decodeFail('WireFault member 1 is forbidden');
    if (index === 10 && leaf) decodeFail('nested WireFault member 10 is forbidden');
    const slot = FAULT_MEMBER_SLOTS[index];
    if (slot === undefined) {
      if (future) {
        reader.skipUnknownValue('WireFault unknown member');
        continue;
      }
      decodeFail('unknown WireFault member');
    }
    if (slot === 'code') {
      const rawCode = readFaultUnsigned(reader, 'WireFault code');
      const numeric = typeof rawCode === 'bigint' ? rawCode : BigInt(rawCode);
      const label = numeric <= BigInt(Number.MAX_SAFE_INTEGER)
        ? FAULT_CODE_LABELS[Number(numeric)]
        : undefined;
      if (label === undefined && !future) decodeFail(`${numeric} is not a registered fault code`);
      members.set(0, label === undefined ? `unknown_fault(${numeric})` : label);
      continue;
    }
    if (future && typeof members.get(0) === 'string') {
      reader.skipUnknownValue('WireFault unknown member');
      continue;
    }
    if (slot === 'path' || slot === 'op_trace') {
      const length = reader.readArrayHeader();
      if (slot === 'path' && length === 0) decodeFail('fault path must not be empty');
      const items: Array<number | bigint> = [];
      for (let s = 0; s < length; s += 1) {
        items.push(slot === 'path' ? readFieldId(reader) : readFaultUnsigned(reader, 'WireFault op slot'));
      }
      members.set(index, items);
    } else if (slot === 'faults') {
      const length = reader.readArrayHeader();
      if (length === 0 || length > MAX_LEAF_FAULTS) decodeFail('invalid leaf fault count');
      const leaves: FaultValue[] = [];
      for (let s = 0; s < length; s += 1) leaves.push(readFaultMembers(reader, true, future));
      members.set(10, leaves);
    } else {
      members.set(index, readFaultUnsigned(reader, `WireFault ${slot}`));
    }
  }
  const code = members.get(0);
  if (code === undefined) decodeFail('WireFault requires member 0 (code)');
  const out: FaultValue = { code: code as string };
  if (typeof code === 'string' && code.startsWith('unknown_fault(')) {
    if (!future) decodeFail('unknown fault code');
    return out;
  }
  for (const index of [2, 3, 4, 5, 6, 7, 8, 9, 10]) {
    const value = members.get(index);
    if (value !== undefined) out[FAULT_MEMBER_SLOTS[index]!] = value;
  }
  return out;
}

function faultCodeOf(value: FaultValue): number {
  return wireFaultCodeFromLabel(value['code'] as string) ?? -1;
}

/** Rust `WireFault::validate` — every violation is the `decode` class here. */
function validateFault(value: FaultValue, leaf = false): void {
  const raw = value['code'];
  if (typeof raw === 'string' && unknownFaultNumber(raw) !== undefined) return;
  const code = faultCodeOf(value);
  // Unknown faults have no known optional-member semantics.
  if (code < 0) return;
  const faults = value['faults'];
  if (faults !== undefined) {
    const children = faults as FaultValue[];
    if (children.length === 0 || children.length > MAX_LEAF_FAULTS) decodeFail('invalid leaf fault count');
    if (children.some((child) => child['faults'] !== undefined)) decodeFail('WireFault nesting exceeds one level');
  }
  if (leaf && faults !== undefined) decodeFail('nested WireFault member 10 is forbidden');
  if (value['path'] !== undefined && value['repo'] === undefined) decodeFail('fault path requires repo scope');
  const hasTrace = value['op_trace'] !== undefined;
  const hasColumn = value['column'] !== undefined;
  if (code === 13 && (!hasTrace || !hasColumn)) decodeFail('ambiguous output requires op trace and column');
  if (code !== 13 && hasColumn) decodeFail('column is only valid for ambiguous output');
  if (!namesAnOperation(code) && hasTrace) decodeFail('op trace is only valid where the fault names an operation');
  if (code === 13 && value['path'] !== undefined) decodeFail('ambiguous output has no field path');
}

function readWireFault(reader: StrictReader, future = false): FaultValue {
  const fault = readFaultMembers(reader, false, future);
  if (future) {
    const code = fault['code'];
    if (typeof code === 'string' && unknownFaultNumber(code) !== undefined) return fault;
  }
  validateFault(fault);
  return fault;
}

function faultUnsignedOf(value: FaultValue, wire: string): number | bigint {
  const raw = value[wire];
  if (typeof raw === 'bigint') return raw;
  if (typeof raw === 'number' && Number.isInteger(raw) && raw >= 0) return raw;
  throw new TypeError(`WireFault ${wire} must be an unsigned integer`);
}

function faultSlotOf(wire: string): number {
  const index = wire === 'code' ? 0 : wire === 'repo' ? 2 : wire === 'path' ? 3 : wire === 'op_trace' ? 4 : wire === 'row_index' ? 5 : wire === 'column' ? 6 : wire === 'iteration_index' ? 7 : wire === 'grammar_member' ? 8 : wire === 'numeric_limit' ? 9 : 10;
  return index;
}

function writeFaultUnsigneds(writer: WireWriter, value: FaultValue, wire: string): void {
  if (wire === 'path' || wire === 'op_trace') {
    const items = value[wire] as Array<number | bigint>;
    if (!Array.isArray(items)) throw new TypeError(`WireFault ${wire} must be an array`);
    writer.writeArrayHeader(items.length);
    for (const item of items) writer.writeUnsigned(item);
    return;
  }
  writer.writeUnsigned(faultUnsignedOf(value, wire));
}

function writeFaultCode(label: unknown): number | bigint {
  if (typeof label !== 'string') throw new TypeError('WireFault code requires a fault-code label string');
  const code = wireFaultCodeFromLabel(label);
  if (code !== undefined) return code;
  const future = unknownFaultNumber(label);
  if (future === undefined) shapeFail(`unknown fault code label "${label}"`);
  return future;
}

function writeLeafFault(writer: WireWriter, value: unknown): void {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new TypeError('WireFault requires an object named-form value');
  }
  const fault = value as FaultValue;
  for (const wire of Object.keys(fault)) {
    if (!FAULT_MEMBERS.includes(wire as (typeof FAULT_MEMBERS)[number])) {
      shapeFail(`WireFault refuses the unknown member "${wire}"`);
    }
  }
  const rawCode = fault['code'];
  const code = writeFaultCode(rawCode);
  if (typeof rawCode === 'string' && unknownFaultNumber(rawCode) !== undefined) {
    if (Object.keys(fault).some((key) => key !== 'code')) {
      shapeFail('unknown WireFault code cannot carry context');
    }
    writer.writeMapHeader(1);
    writer.writeUnsigned(0);
    writer.writeUnsigned(code);
    return;
  }
  if (fault['faults'] !== undefined) shapeFail('nested WireFault member 10 is forbidden');
  validateFault(fault, true);
  const present = FAULT_MEMBERS.filter((wire) => wire !== 'faults' && fault[wire] !== undefined);
  writer.writeMapHeader(present.length);
  for (const wire of present) {
    writer.writeUnsigned(faultSlotOf(wire));
    if (wire === 'code') writer.writeUnsigned(code);
    else writeFaultUnsigneds(writer, fault, wire);
  }
}

function writeWireFault(writer: WireWriter, value: unknown): void {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new TypeError('WireFault requires an object named-form value');
  }
  const fault = value as FaultValue;
  const code = writeFaultCode(fault['code']);
  for (const wire of Object.keys(fault)) {
    if (!FAULT_MEMBERS.includes(wire as (typeof FAULT_MEMBERS)[number])) {
      shapeFail(`WireFault refuses the unknown member "${wire}"`);
    }
  }
  if (typeof fault['code'] === 'string' && unknownFaultNumber(fault['code']) !== undefined) {
    if (Object.keys(fault).some((key) => key !== 'code')) {
      shapeFail('unknown WireFault code cannot carry context');
    }
    writer.writeMapHeader(1);
    writer.writeUnsigned(0);
    writer.writeUnsigned(code);
    return;
  }
  if (fault['path'] !== undefined && fault['repo'] === undefined) {
    shapeFail('fault path requires repo scope');
  }
  const faults = fault['faults'];
  if (faults !== undefined && (!Array.isArray(faults) || faults.length === 0 || faults.length > MAX_LEAF_FAULTS)) {
    shapeFail('invalid leaf fault count');
  }
  validateFault(fault);
  const present = FAULT_MEMBERS.filter((wire) => fault[wire] !== undefined);
  writer.writeMapHeader(present.length);
  for (const wire of present) {
    writer.writeUnsigned(faultSlotOf(wire));
    if (wire === 'code') writer.writeUnsigned(code);
    else if (wire === 'faults') {
      writer.writeArrayHeader((faults as FaultValue[]).length);
      for (const leaf of faults as FaultValue[]) writeLeafFault(writer, leaf);
    } else writeFaultUnsigneds(writer, fault, wire);
  }
}

// ---------------------------------------------------------------------------
// AsOfVisibilityTimeout (numeric round). The Rust variant (db_message.rs
// `AsOfVisibilityTimeout`) is a keyed map with numeric member slots —
// 0 fault (`WireFault`), 1 requested (u64), 2 visible_through (u64),
// 3 blocking_version (u64). The fault is read by the reader above. Every
// malformed frame is the `decode` class: duplicates, missing members
// (Rust `missing_field`) and rejected member keys. Unknown member indexes
// are skipped (their value still fully parsed), like the derived structs
// without `deny_unknown_fields`. Pinned by the vector
// `dbresponse-as-of-visibility-timeout` `8102840081000a012b02280329`
// (fault code 10 = `internal`, requested 43, visible_through 40,
// blocking_version 41).
// ---------------------------------------------------------------------------

/** Wire member slot -> named-form key for the three u64 members. */
const AS_OF_UNSIGNED_MEMBERS: readonly (readonly [number, string])[] = Object.freeze([
  [1, 'requested'], [2, 'visible_through'], [3, 'blocking_version'],
]);

function readAsOfVisibilityTimeout(reader: StrictReader): Record<string, unknown> {
  const count = reader.readStructHeader();
  const seen = new Set<number>();
  const members = new Map<number, unknown>();
  for (let i = 0; i < count; i += 1) {
    const raw = readFaultUnsigned(reader, 'as_of_visibility_timeout member key');
    const index = faultSmall(raw);
    if (seen.has(index)) decodeFail(`duplicate as_of_visibility_timeout member index ${index}`);
    seen.add(index);
    if (index === 0) {
      members.set(0, readWireFault(reader, true));
    } else {
      const member = AS_OF_UNSIGNED_MEMBERS.find(([slot]) => slot === index);
      if (member === undefined) {
        // A derived struct without `deny_unknown_fields`: the value is
        // still fully parsed, then skipped.
        reader.skipUnknownValue('as_of_visibility_timeout member');
        continue;
      }
      members.set(index, readFaultUnsigned(reader, `as_of_visibility_timeout ${member[1]}`));
    }
  }
  const out: Record<string, unknown> = {};
  const fault = members.get(0);
  if (fault === undefined) decodeFail('missing as_of_visibility_timeout member "fault" at index 0');
  out['fault'] = fault;
  for (const [slot, wire] of AS_OF_UNSIGNED_MEMBERS) {
    const value = members.get(slot);
    if (value === undefined) decodeFail(`missing as_of_visibility_timeout member "${wire}" at index ${slot}`);
    out[wire] = value;
  }
  return out;
}

function writeAsOfVisibilityTimeout(writer: WireWriter, value: unknown): void {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new TypeError('as_of_visibility_timeout requires an object named-form value');
  }
  const record = value as Record<string, unknown>;
  for (const wire of Object.keys(record)) {
    if (wire !== 'fault' && wire !== 'requested' && wire !== 'visible_through' && wire !== 'blocking_version') {
      shapeFail(`as_of_visibility_timeout named-form value has undeclared struct field "${wire}"`);
    }
  }
  // Rust has no `skip_serializing_if` on any member: all four are written,
  // in index order 0, 1, 2, 3.
  writer.writeMapHeader(4);
  writer.writeUnsigned(0);
  writeWireFault(writer, record['fault']);
  for (const [slot, wire] of AS_OF_UNSIGNED_MEMBERS) {
    writer.writeUnsigned(slot);
    writer.writeUnsigned(faultUnsignedOf(record, wire));
  }
}

const TABLE: RootVariantTable = DB_RESPONSE_IDS as unknown as RootVariantTable;
const PAYLOAD_TABLES: RootPayloadFieldTables = DB_RESPONSE_PAYLOAD_FIELDS as unknown as RootPayloadFieldTables;
// Round C4l: the seeded NEWTYPE-over-slice-enum payload variants (the
// payload IS the enum value; see `payloadEnumReadersFromTables`) — the
// generated `DB_RESPONSE_PAYLOAD_ENUMS` carries `repl: 'ReplResponse'`.
const PAYLOAD_ENUM_TABLES = DB_RESPONSE_PAYLOAD_ENUMS as unknown as Readonly<Record<string, string>>;

const DEPTH_BUDGET = SLICE_DEPTH_BUDGET;
const PAYLOAD_READERS: RootPayloadReaders = {
  // Lane #2618: a DbResponse SUCCESS payload establishes the reader's reply
  // scope, so every nested value (BatchResponse, VisibilityState::Pending,
  // DurabilityOverride in the status reply) inherits the tolerance.
  ...payloadReadersFromTables(PAYLOAD_TABLES, SLICE_CODEC, DEPTH_BUDGET, true),
  ...payloadEnumReadersFromTables(PAYLOAD_ENUM_TABLES, SLICE_CODEC, DEPTH_BUDGET, true),
  // This public root is strict; the caller's request and reply decoder decide the future-code policy.
  'error': (reader: StrictReader) => readWireFault(reader),
  // The `as_of_visibility_timeout` payload carries the same fault map.
  'as_of_visibility_timeout': (reader: StrictReader) => readAsOfVisibilityTimeout(reader),
};
const PAYLOAD_ENCODERS: RootPayloadEncoders = {
  ...payloadEncodersFromTables(PAYLOAD_TABLES, SLICE_CODEC, DEPTH_BUDGET),
  ...payloadEnumEncodersFromTables(PAYLOAD_ENUM_TABLES, SLICE_CODEC, DEPTH_BUDGET),
  'error': (writer: WireWriter, value: Record<string, unknown>) => writeWireFault(writer, value),
  'as_of_visibility_timeout': (writer: WireWriter, value: Record<string, unknown>) => writeAsOfVisibilityTimeout(writer, value),
};

export type DbResponseValue = { readonly kind: string } & Readonly<Record<string, unknown>>;

export function encodeDbResponse(value: DbResponseValue): Uint8Array {
  return encodeRootValue('DbResponse', TABLE, PAYLOAD_ENCODERS, 'kind', value);
}

export function decodeDbResponse(bytes: Uint8Array): DbResponseValue {
  return decodeRootValue('DbResponse', TABLE, PAYLOAD_READERS, 'kind', bytes) as DbResponseValue;
}

/**
 * The error reply of a newer server, read after `decodeDbResponse` refused it:
 * unknown members are dropped and an unregistered code becomes
 * `unknown_fault(N)`. `undefined` for anything that is not an error reply.
 */
export function decodeFutureFault(bytes: Uint8Array): DbResponseValue | undefined {
  try {
    const reader = new StrictReader(bytes);
    if (reader.readStructHeader() !== 1) return undefined;
    const rootId = Number(reader.readIdentifier('reply'));
    if (rootId === TABLE['error']!.id) {
      const fault = readWireFault(reader, true);
      reader.finish();
      return { kind: 'error', ...fault };
    }
    const variant = Object.entries(TABLE).find(([, entry]) => entry.id === rootId)?.[0];
    const payload = PAYLOAD_READERS[variant ?? ''];
    if (variant === undefined || payload === undefined) return undefined;
    const decoded = payload(reader) as Record<string, unknown>;
    reader.finish();
    return { kind: variant, ...decoded };
  } catch {
    return undefined;
  }
}
