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
// WireFault (numeric round: DbResponse::Error payload). The generated
// `DB_RESPONSE_PAYLOAD_FIELDS['error']` table still carries the retired
// `{code: string, message: string}` shape; the Rust codec is authoritative:
// `WireFault` (wire/scalars/wire_fault.rs) is a keyed map with numeric member
// slots — 0 code (a fault code), 1 FORBIDDEN, 2 repo, 3 path, 4 op_trace,
// 5 row_index, 6 column, 7 iteration_index, 8 grammar_member, 9 numeric_limit,
// 10 faults (leaf faults, top level only). Every malformed frame is the
// `decode` class (signed markers included); duplicate/unknown/forbidden
// members and the one-level nesting bound are refused. Because
// `ids/generated` is read-only, this table is pinned locally here.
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
  const code = faultSmall(readFaultUnsigned(reader, 'WireFault code'));
  const label = FAULT_CODE_LABELS[code] ?? (future ? `unknown_fault(${code})` : undefined);
  if (label === undefined) decodeFail('unknown fault code');
  return label;
}

/** Field-id segment: nonzero unsigned (`FieldId::new` refuses zero). */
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
  const seen = new Set<number>();
  const members = new Map<number, unknown>();
  for (let i = 0; i < count; i += 1) {
    const index = faultSmall(readFaultUnsigned(reader, 'WireFault member key'));
    if (seen.has(index)) decodeFail('duplicate WireFault member');
    seen.add(index);
    if (index === 1) decodeFail('WireFault member 1 is forbidden');
    if (index === 10 && leaf) decodeFail('nested WireFault member 10 is forbidden');
    const slot = FAULT_MEMBER_SLOTS[index];
    const code = members.get(0) as string | undefined;
    // Of an unknown code no member is read: its meaning may differ.
    if (future && (slot === undefined || (index !== 0 && code?.startsWith('unknown_fault(')))) {
      reader.skipUnknownValue('WireFault unknown member');
      continue;
    }
    if (slot === undefined) decodeFail('unknown WireFault member');
    if (slot === 'code') {
      members.set(0, readFaultCode(reader, future));
    } else if (slot === 'path' || slot === 'op_trace') {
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
      // A leaf of an unregistered code is left out.
      const known = leaves.filter((item) => !(item['code'] as string).startsWith('unknown_fault('));
      if (known.length > 0) members.set(10, known);
    } else {
      members.set(index, readFaultUnsigned(reader, `WireFault ${slot}`));
    }
  }
  const code = members.get(0);
  if (code === undefined) decodeFail('WireFault requires member 0 (code)');
  const out: FaultValue = { code: code as string };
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
  const faults = value['faults'];
  if (faults !== undefined) {
    const children = faults as FaultValue[];
    if (children.length === 0 || children.length > MAX_LEAF_FAULTS) decodeFail('invalid leaf fault count');
    if (children.some((child) => child['faults'] !== undefined)) decodeFail('WireFault nesting exceeds one level');
  }
  if (leaf && faults !== undefined) decodeFail('nested WireFault member 10 is forbidden');
  if (value['path'] !== undefined && value['repo'] === undefined) decodeFail('fault path requires repo scope');
  const code = faultCodeOf(value);
  const hasTrace = value['op_trace'] !== undefined;
  const hasColumn = value['column'] !== undefined;
  if (code === 13 && (!hasTrace || !hasColumn)) decodeFail('ambiguous output requires op trace and column');
  if (code !== 13 && hasColumn) decodeFail('column is only valid for ambiguous output');
  if (!namesAnOperation(code) && hasTrace) decodeFail('op trace is only valid where the fault names an operation');
  if (code === 13 && value['path'] !== undefined) decodeFail('ambiguous output has no field path');
}

function readWireFault(reader: StrictReader): FaultValue {
  const out = readFaultMembers(reader, false);
  validateFault(out);
  return out;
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
  const code = typeof rawCode === 'string' ? wireFaultCodeFromLabel(rawCode) : undefined;
  if (code === undefined) shapeFail('WireFault leaf requires a known fault-code label');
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
  const code = fault['code'];
  if (typeof code !== 'string') throw new TypeError('WireFault code requires a fault-code label string');
  const codeNumber = wireFaultCodeFromLabel(code);
  if (codeNumber === undefined) shapeFail(`unknown fault code label "${code}"`);
  for (const wire of Object.keys(fault)) {
    if (!FAULT_MEMBERS.includes(wire as (typeof FAULT_MEMBERS)[number])) {
      shapeFail(`WireFault refuses the unknown member "${wire}"`);
    }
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
    if (wire === 'code') writer.writeUnsigned(codeNumber);
    else if (wire === 'faults') {
      writer.writeArrayHeader((faults as FaultValue[]).length);
      for (const leaf of faults as FaultValue[]) writeLeafFault(writer, leaf);
    } else writeFaultUnsigneds(writer, fault, wire);
  }
}

// ---------------------------------------------------------------------------
// AsOfVisibilityTimeout (numeric round). The generated
// `DB_RESPONSE_PAYLOAD_FIELDS['as_of_visibility_timeout']` still carries the
// retired `{0: code string, 1: message string, 2-4 u64}` shape; the Rust
// variant (db_message.rs `AsOfVisibilityTimeout`) is a keyed map with
// numeric member slots — 0 fault (`WireFault`), 1 requested (u64),
// 2 visible_through (u64), 3 blocking_version (u64). Because
// `ids/generated` is read-only, this variant is pinned locally here. Every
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
      members.set(0, readWireFault(reader));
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
  // Numeric round: the `error` payload is the Rust `WireFault` map, not the
  // retired `{code, message}` struct the generated table pins.
  'error': (reader: StrictReader) => readWireFault(reader),
  // Numeric round: the `as_of_visibility_timeout` payload is the Rust
  // `{fault: WireFault, requested, visible_through, blocking_version}` map,
  // not the retired `{code, message, ...}` struct the generated table pins.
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
    if (Number(reader.readIdentifier('reply')) !== TABLE['error']!.id) return undefined;
    const fault = readFaultMembers(reader, false, true);
    reader.finish();
    return { kind: 'error', ...fault };
  } catch {
    return undefined;
  }
}
