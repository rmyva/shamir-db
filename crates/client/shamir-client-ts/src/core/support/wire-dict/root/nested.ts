/**
 * The nested slice codec of the wire dictionary (round C3; round C4a adds the
 * externally tagged enum family): reads and writes
 * the value of any member whose type names a slice type, driven by the
 * generated tables of `../ids/generated/nested.gen.ts` and the Rust byte rules they
 * pin; adapter-owned types dispatch through the closed registry:
 * - a plain unit enum is the bare unsigned variant index in declaration
 *   order (`indexed_keys.rs` `serialize_unit_variant` → `serialize_u32`);
 *   the named-form value is the snapshot's wire string; an index outside the
 *   table is the `decode` error class of the Rust decoder;
 * - an externally tagged enum (round C4a, `shamir-wire-derive/src/lib.rs`
 *   lines 117-147, pinned by
 *   `converted/read_side/visibility_tests.rs` lines 43-155) is a unit variant
 *   as the bare id (also decodable as the one-entry map `{id: nil}`, oracle
 *   line 151-154), a NEWTYPE variant (round C4c-1, pinned by
 *   `converted/read_side/untagged/aggregate_field_tests.rs` lines 15-27 and
 *   `converted/read_side/untagged/num_dto_tests.rs` lines 17-38) or a struct
 *   variant as the one-entry map `{index: payload}` keyed by declaration
 *   index — the newtype payload is the single inner value, the struct
 *   payload the member map; the whole enum site is
 *   parsed by `readExternalEnum` so every error class (invalid-identifier,
 *   invalid-shape, multiple-entries, decode, positional-struct) matches the
 *   Rust decoder INCLUDING inside nested payloads (`entry.rs` maps the
 *   generated visitor's error strings at any depth). The named-form value of
 *   a unit variant is the snapshot's wire string (exactly how C3 returns a
 *   unit enum); the named-form value of a struct or newtype variant is the
 *   DISCRIMINATED OBJECT `{ variant: <variant wire name>, ...members }` —
 *   the same shape is accepted on encode, and a string naming a unit variant
 *   encodes the bare id;
 * - a transparent newtype is its inner terminal value with no wrapper
 *   (`CursorId`/`RequestExecId` over `u64`, cursor_id.rs; `SecretString` as a
 *   plain string, shamir-types/src/entries/secret.rs);
 * - a plain struct is the keyed member map of its table (recursed through
 *   `readStructPayload`/`writeStructPayload`), rejecting unknown members for
 *   a `deny_unknown_fields` type (skipped in the REPLY context, lane #2618).
 *
 * The recursion depth bound is computed ONCE from the generated table graph
 * (`sliceDepthBudget()`), never from input; exceeding it is a `decode` error.
 */

import { WireStrictError } from '../primitives/errors.js';
import { type RootStructField, normalizeInt, readTerminalValue, writeTerminalValue, validateQueryResultValueTree, validateSelectValue } from './common.js';
import { type StrictReader, type WireKey, type WireValue, readExternalEnum, MAX_SKIP_DEPTH, SLICE_DEPTH_BUDGET, type ExternalEnumVariant } from '../primitives/reader.js';
import { type WireWriter } from '../primitives/writer.js';
import {
  type SliceCodec,
  type StructMemberReadOverride,
  type StructMemberWriteOverride,
  readFieldValue,
  readStructPayload,
  writeBaseValue,
  writeStructPayload,
} from './payload.js';
import { SLICE_ADAPTERS, SLICE_ENUMS, SLICE_EXT_ENUMS, SLICE_NEWTYPES, SLICE_SPARSE_ENUMS, SLICE_STRUCTS } from '../ids/generated/nested.gen.js';
import { getAdapter } from '../adapters/index.js';
import { validateInsertOpRecords } from '../adapters/impl/c4e/insert-record.js';
import { publishSliceCodec } from '../adapters/slice-codec.js';
import { readDVal, writeDVal, readWriteDVal, writeWriteDVal } from '../adapters/impl/c4e/dval.js';

interface StructTable {
  readonly deny: boolean;
  readonly fields: readonly RootStructField[];
}

/** One variant row of an externally tagged enum table (round C4a; round
 * C4c-1 adds the `newtype` flag: a NEWTYPE variant carries exactly one
 * member and its `{id: payload}` payload is that single member value, not a
 * member map). */
interface ExtEnumVariantRow {
  readonly index: number;
  readonly wire: string;
  readonly unit: boolean;
  readonly newtype?: true;
  readonly fields: readonly RootStructField[];
}

/** Generated table of one externally tagged enum of the slice. */
interface ExtEnumTable {
  readonly deny: boolean;
  /** Round C4gh: a PLAIN `#[derive(Serialize, Deserialize)]` enum — the
   * exact converted Rust oracles pin the whole plain-Serde class set
   * (at_tests.rs lines 143-151, purge_tests.rs lines 236-247,
   * subscription_tests.rs lines 271-290, ddl_op_state_tests.rs lines 181-200,
   * ddl_op_kind_tests.rs lines 236-249): an unknown UNSIGNED variant
   * identifier AND the enum-site shape mismatches (empty map, bare
   * payload-variant id, multi-entry map) are `decode`, not
   * `invalid-identifier`/`invalid-shape`/`multiple-entries`. */
  readonly plain?: true;
  readonly variants: readonly ExtEnumVariantRow[];
}

const ENUMS: Readonly<Record<string, readonly string[]>> = SLICE_ENUMS;
// Seeded unit enums whose variants carry EXPLICIT SPARSE numeric ids ([wire, id] pairs).
const SPARSE_ENUMS = SLICE_SPARSE_ENUMS as unknown as Readonly<Record<string, readonly (readonly [string, number])[]>>;
interface SparseEnumMaps {
  readonly idByWire: ReadonlyMap<string, number>;
  readonly wireById: ReadonlyMap<number, string>;
}
const SPARSE_ENUM_TABLES = new Map<string, SparseEnumMaps>();
function sparseEnumTable(type: string): SparseEnumMaps {
  const cached = SPARSE_ENUM_TABLES.get(type);
  if (cached !== undefined) return cached;
  const rows = SPARSE_ENUMS[type]!;
  const idByWire = new Map<string, number>();
  const wireById = new Map<number, string>();
  for (const [wire, id] of rows) {
    idByWire.set(wire, id);
    wireById.set(id, wire);
  }
  const built = { idByWire, wireById };
  SPARSE_ENUM_TABLES.set(type, built);
  return built;
}
const NEWTYPES: Readonly<Record<string, string>> = SLICE_NEWTYPES;
// The generated literal infers `serde` as `string[][]`, not the pair tuples of
// `RootStructField`; the double cast is the same one the root tables use.
const STRUCTS = SLICE_STRUCTS as unknown as Readonly<Record<string, StructTable>>;
const EXT_ENUMS = SLICE_EXT_ENUMS as unknown as Readonly<Record<string, ExtEnumTable>>;
// The generated literal infers the per-row literal type, not a string-keyed
// record; the double cast is the same one the other tables use.
const ADAPTER_OWNED = SLICE_ADAPTERS as unknown as Readonly<Record<string, unknown>>;

/** True when the type names a plain unit enum of the slice. */
export function isSliceEnum(type: string): boolean {
  return Object.hasOwn(ENUMS, type);
}

/** True when the type names an externally tagged enum of the slice (round C4a). */
export function isSliceExtEnum(type: string): boolean {
  return Object.hasOwn(EXT_ENUMS, type);
}

/** True when the type names a transparent newtype of the slice. */
export function isSliceNewtype(type: string): boolean {
  return Object.hasOwn(NEWTYPES, type);
}

/** True when the type names a plain struct of the slice. */
export function isSliceStruct(type: string): boolean {
  return Object.hasOwn(STRUCTS, type);
}

/** True when the type names an adapter-owned type of the slice (round C4c-2). */
export function isSliceAdapter(type: string): boolean {
  // Own keys only: a name inherited from `Object.prototype` (e.g.
  // `constructor`, `toString`) must not count as adapter-owned.
  return Object.hasOwn(ADAPTER_OWNED, type);
}

/** True when the type names an explicit-sparse-id unit enum of the slice. */
export function isSliceSparseEnum(type: string): boolean {
  return Object.hasOwn(SPARSE_ENUMS, type);
}

/** The slice's unit-enum wire names of one enum type (declaration order). */
export function sliceEnumVariants(type: string): readonly string[] {
  if (!Object.hasOwn(ENUMS, type)) {
    throw new TypeError(`${type} is not a unit enum of the wire dictionary slice`);
  }
  return ENUMS[type]!;
}

function pseudoField(type: string, wire: string): RootStructField {
  return { index: 0, wire, type, option: false, serde: [] };
}

function depthError(what: string): WireStrictError {
  return new WireStrictError('decode', `${what}: nested slice depth budget exceeded`);
}

/**
 * One immutable cached decode row of an externally tagged enum type: the
 * classification and the payload reader live here ONCE per type; the
 * per-call `depth` is a second argument of `readPayload`, never captured —
 * so the cached structure carries no per-message state.
 */
type CachedExtVariant =
  | { readonly id: number; readonly unit: true }
  | {
      readonly id: number;
      readonly unit: false;
      readonly readPayload: (payloadReader: StrictReader, depth: number) => Record<string, unknown>;
    };

/** The per-type immutable decode structures, built once and reused. */
interface CachedExtTable {
  readonly variants: readonly CachedExtVariant[];
  readonly rowById: ReadonlyMap<number, ExtEnumVariantRow>;
}

// Cache keyed by the TYPE NAME: `readSliceValue` resolves each type through
// the fixed generated `EXT_ENUMS` tables, so one name identifies exactly one
// immutable table. Entries are built once and never mutated afterwards (JS
// is single-threaded); the per-call depth flows through `readPayload`'s
// second argument, adapted at the single call site in `readSliceValue`.
/**
 * Round numeric-fkts32b (task #2361): the numeric field-id program moved
 * two slice members onto field-id grammars while their generated rows
 * still spell the pre-numeric string types (`ids/generated/nested.gen.ts`
 * is a generated, read-only table; the numeric override lives here in the
 * routing codec):
 * - `InsertConflict.target` is `Vec<IdPath>` (Rust
 *   `ops/write/insert_conflict.rs` `validate_targets`): nonempty, every
 *   path EXACTLY ONE nonzero u64 segment, segments DISTINCT; a violation
 *   is the serde `custom` error — the `decode` class.
 * - `AggregateField::Field` carries the `IdPath` grammar (Rust
 *   `read/core/field_path.rs` `IdPath` = nonempty `Vec<FieldId(u64)>`
 *   with nonzero segments; oracle
 *   `converted/read_side/untagged/aggregate_field_tests.rs` decodes
 *   `Field([FieldId(2)])` from `81 00 91 02`): the shared `u64-array`
 *   terminal, not the stale `string-array` of the generated row.
 */
function readConflictTargets(reader: StrictReader, field: RootStructField): unknown {
  const count = reader.readArrayHeader();
  if (count === 0) {
    throw new WireStrictError('decode', `${field.wire}: conflict targets must be nonempty`);
  }
  const seen = new Set<string>();
  const targets: Array<[number | bigint]> = [];
  for (let i = 0; i < count; i += 1) {
    const segments = reader.readArrayHeader();
    if (segments !== 1) {
      throw new WireStrictError('decode', `${field.wire}: conflict targets must be one-segment field paths`);
    }
    const id = reader.readU64();
    if ((typeof id === 'bigint' ? id <= 0n : id <= 0)) {
      throw new WireStrictError('decode', `${field.wire}: conflict target field id must be a nonzero unsigned integer`);
    }
    const key = String(id);
    if (seen.has(key)) {
      throw new WireStrictError('decode', `${field.wire}: conflict targets must be distinct`);
    }
    seen.add(key);
    targets.push([normalizeInt(id)]);
  }
  return targets;
}

function writeConflictTargets(writer: WireWriter, field: RootStructField, raw: unknown): void {
  if (!Array.isArray(raw) || raw.length === 0) {
    throw new TypeError(`${field.wire} requires a nonempty array of one-segment field paths`);
  }
  const seen = new Set<string>();
  writer.writeArrayHeader(raw.length);
  for (const path of raw) {
    if (!Array.isArray(path) || path.length !== 1) {
      throw new TypeError(`${field.wire} requires one-segment field paths`);
    }
    const id = path[0];
    if (typeof id !== 'number' && typeof id !== 'bigint') {
      throw new TypeError(`${field.wire} requires unsigned field-id integers`);
    }
    if (typeof id === 'bigint' ? id <= 0n : id <= 0) {
      throw new WireStrictError('decode', `${field.wire}: conflict target field id must be nonzero`);
    }
    const key = String(id);
    if (seen.has(key)) {
      throw new WireStrictError('decode', `${field.wire}: conflict targets must be distinct`);
    }
    seen.add(key);
    writer.writeArrayHeader(1);
    writer.writeUnsigned(id);
  }
}

/**
 * Round numeric-fktsraw (task #2342 residual): Rust `QueryResult.value` is
 * `Option<QueryResultValue>` — a RAW `rmpv::Value` parsed by
 * `RawQueryResultValueVisitor` (`read/core/results/query_result.rs` 419-424,
 * `raw_value.rs`), NOT a string-keyed `QueryValue`. The generated nested row
 * still spells `QueryValue`; the numeric override lives here.
 * - read: the generic `WireValue` tree with integer map keys preserved;
 *   a signed-integer map-key marker is the `decode` class (`raw_value.rs`
 *   `in_key` / `reject_signed_marker`: "map keys must use unsigned integer
 *   MessagePack markers"), while value positions keep signed integers.
 * - write: `writer.writeValue`, the exact raw tree.
 */
function isSignedIntegerMarker(marker: number): boolean {
  return marker >= 0xe0 || marker === 0xd0 || marker === 0xd1 || marker === 0xd2 || marker === 0xd3;
}

function isMapMarkerByte(marker: number): boolean {
  return (marker >= 0x80 && marker <= 0x8f) || marker === 0xde || marker === 0xdf;
}

function isArrayMarkerByte(marker: number): boolean {
  return (marker >= 0x90 && marker <= 0x9f) || marker === 0xdc || marker === 0xdd;
}

/** Read one generic map key under the raw QueryResultValue key rule:
 * unsigned integers, strings and BINs only; signed-integer markers refused. */
function readRawKeyStrict(reader: StrictReader): WireKey {
  const marker = reader.peekByte();
  if (marker === undefined) {
    throw new WireStrictError('decode', 'MessagePack input ended early');
  }
  if (marker <= 0x7f || marker === 0xcc || marker === 0xcd || marker === 0xce || marker === 0xcf) {
    return normalizeInt(reader.readI64());
  }
  if (isSignedIntegerMarker(marker)) {
    throw new WireStrictError('decode', 'map keys must use unsigned integer MessagePack markers');
  }
  if ((marker >= 0xa0 && marker <= 0xbf) || marker === 0xd9 || marker === 0xda || marker === 0xdb) {
    return reader.readStr();
  }
  if (marker === 0xc4 || marker === 0xc5 || marker === 0xc6) {
    return reader.readBin();
  }
  throw new WireStrictError('decode', 'unsupported MessagePack map key marker');
}

function readRawWireValue(reader: StrictReader, depth: number, inKey: boolean): WireValue {
  const marker = reader.peekByte();
  if (marker === undefined) {
    throw new WireStrictError('decode', 'MessagePack input ended early');
  }
  if (marker === 0xc1) {
    throw new WireStrictError('decode', 'reserved MessagePack marker 0xc1');
  }
  if (marker <= 0x7f || isSignedIntegerMarker(marker) || marker === 0xcc || marker === 0xcd || marker === 0xce || marker === 0xcf) {
    if (inKey && isSignedIntegerMarker(marker)) {
      throw new WireStrictError('decode', 'map keys must use unsigned integer MessagePack markers');
    }
    return normalizeInt(reader.readI64());
  }
  if (isMapMarkerByte(marker)) {
    if (depth > MAX_SKIP_DEPTH) {
      throw new WireStrictError('decode', 'generic value: nested depth budget exceeded');
    }
    const count = reader.readMapHeader();
    const entries: { readonly key: WireKey; readonly value: WireValue }[] = [];
    for (let i = 0; i < count; i += 1) {
      const key = readRawKeyStrict(reader);
      const value = readRawWireValue(reader, depth + 1, false);
      entries.push({ key, value });
    }
    return { entries };
  }
  if (isArrayMarkerByte(marker)) {
    if (depth > MAX_SKIP_DEPTH) {
      throw new WireStrictError('decode', 'generic value: nested depth budget exceeded');
    }
    const count = reader.readArrayHeader();
    const items: WireValue[] = [];
    for (let i = 0; i < count; i += 1) {
      items.push(readRawWireValue(reader, depth + 1, inKey));
    }
    return items;
  }
  return reader.readValue(depth);
}

function readQueryResultValue(reader: StrictReader): unknown {
  const value = readRawWireValue(reader, 1, false);
  validateQueryResultValueTree(value);
  return value;
}

function writeQueryResultValue(writer: WireWriter, _field: RootStructField, raw: unknown): void {
  writer.writeValue(raw as WireValue);
}

const QUERY_RESULT_READERS: Readonly<Record<string, StructMemberReadOverride>> = { value: readQueryResultValue };
const QUERY_RESULT_WRITERS: Readonly<Record<string, StructMemberWriteOverride>> = { value: writeQueryResultValue };

const INSERT_CONFLICT_READERS: Readonly<Record<string, StructMemberReadOverride>> = { target: readConflictTargets };
const INSERT_CONFLICT_WRITERS: Readonly<Record<string, StructMemberWriteOverride>> = { target: writeConflictTargets };

function asUnsigned64(raw: unknown, what: string): bigint {
  if (typeof raw === 'bigint') {
    if (raw < 0n || raw > 0xffffffffffffffffn) {
      throw new TypeError(`${what} requires an unsigned 64-bit integer`);
    }
    return raw;
  }
  if (typeof raw !== 'number' || !Number.isSafeInteger(raw) || raw < 0) {
    throw new TypeError(`${what} requires an unsigned 64-bit integer`);
  }
  return BigInt(raw);
}

function readIdPathValue(reader: StrictReader, what: string): Array<number | bigint> {
  const count = reader.readArrayHeader();
  if (count === 0) {
    throw new WireStrictError('decode', `${what}: field path must not be empty`);
  }
  const segments: Array<number | bigint> = [];
  for (let i = 0; i < count; i += 1) {
    const seg = reader.readU64();
    if (seg === 0n) {
      throw new WireStrictError('decode', `${what}: field id must be nonzero`);
    }
    segments.push(normalizeInt(seg));
  }
  return segments;
}

function writeIdPathValue(writer: WireWriter, raw: unknown, what: string): void {
  if (!Array.isArray(raw) || raw.length === 0) {
    throw new TypeError(`${what} requires a nonempty field path array`);
  }
  writer.writeArrayHeader(raw.length);
  for (const seg of raw) {
    const id = asUnsigned64(seg, what);
    if (id === 0n) {
      throw new TypeError(`${what} requires nonzero field ids`);
    }
    writer.writeUnsigned(id);
  }
}

function readFieldTargetValue(reader: StrictReader, what: string): unknown {
  const marker = reader.peekByte();
  if (marker !== undefined && isMapMarkerByte(marker)) {
    const count = reader.readMapHeader();
    if (count !== 1) {
      throw new WireStrictError('decode', `${what}: field target map must have exactly one entry`);
    }
    const key = reader.readU64();
    if (key === 0n) {
      return { output: normalizeInt(reader.readU64()) };
    }
    if (key === 1n) {
      reader.readNil();
      return { identity: true };
    }
    throw new WireStrictError('decode', `${what}: unknown field target identifier ${key}`);
  }
  return readIdPathValue(reader, what);
}

function writeFieldTargetValue(writer: WireWriter, raw: unknown, what: string): void {
  if (Array.isArray(raw)) {
    writeIdPathValue(writer, raw, what);
    return;
  }
  if (typeof raw === 'object' && raw !== null) {
    const record = raw as Record<string, unknown>;
    if (Object.hasOwn(record, 'output')) {
      writer.writeMapHeader(1);
      writer.writeUnsigned(0);
      writer.writeUnsigned(asUnsigned64(record['output'], what));
      return;
    }
    if (record['identity'] === true) {
      writer.writeMapHeader(1);
      writer.writeUnsigned(1);
      writer.writeNil();
      return;
    }
  }
  throw new TypeError(`${what} requires a field path array, {output} or {identity: true}`);
}

function readReturningFields(reader: StrictReader, what: string): unknown {
  if (reader.peekByte() === 0xc0) {
    reader.readNil();
    return null;
  }
  const count = reader.readArrayHeader();
  const targets: unknown[] = [];
  for (let i = 0; i < count; i += 1) {
    const target = readFieldTargetValue(reader, what);
    if (Array.isArray(target)) {
      if (target.length !== 1) {
        throw new WireStrictError('decode', `${what}: RETURNING projection accepts only one-segment field paths`);
      }
    } else {
      const record = target as Record<string, unknown>;
      if (typeof target !== 'object' || target === null || record['identity'] !== true) {
        throw new WireStrictError('decode', `${what}: RETURNING projection does not accept output-alias targets`);
      }
    }
    targets.push(target);
  }
  return targets;
}

function writeReturningFields(writer: WireWriter, raw: unknown, what: string): void {
  if (!Array.isArray(raw) || raw === null) {
    throw new TypeError(`${what} requires a non-null array of field targets`);
  }
  writer.writeArrayHeader(raw.length);
  for (const target of raw) {
    if (Array.isArray(target)) {
      if (target.length !== 1) {
        throw new TypeError(`${what} accepts only one-segment field paths`);
      }
    } else if (typeof target !== 'object' || target === null || (target as Record<string, unknown>)['identity'] !== true) {
      throw new TypeError(`${what} accepts only one-segment field paths or {identity: true} targets`);
    }
    writeFieldTargetValue(writer, target, what);
  }
}

function readOutputSlotValue(reader: StrictReader, what: string): number | bigint {
  return normalizeInt(reader.readU64());
}

function writeOutputSlotValue(writer: WireWriter, raw: unknown, what: string): void {
  writer.writeUnsigned(asUnsigned64(raw, what));
}

function readGroupByFields(reader: StrictReader, what: string): unknown {
  const count = reader.readArrayHeader();
  const fields: unknown[] = [];
  for (let i = 0; i < count; i += 1) {
    fields.push(readIdPathValue(reader, `${what} field path`));
  }
  return fields;
}

function writeGroupByFields(writer: WireWriter, raw: unknown, what: string): void {
  if (!Array.isArray(raw)) {
    throw new TypeError(`${what} requires an array of field paths`);
  }
  writer.writeArrayHeader(raw.length);
  for (const entry of raw) {
    writeIdPathValue(writer, entry, what);
  }
}

function readGroupByOutputSlots(reader: StrictReader, what: string): unknown {
  const count = reader.readArrayHeader();
  const slots: Array<number | bigint> = [];
  for (let i = 0; i < count; i += 1) {
    slots.push(normalizeInt(reader.readU64()));
  }
  return slots;
}

function writeGroupByOutputSlots(writer: WireWriter, raw: unknown, what: string): void {
  if (!Array.isArray(raw)) {
    throw new TypeError(`${what} requires an array of output slots`);
  }
  writer.writeArrayHeader(raw.length);
  for (const slot of raw) {
    writer.writeUnsigned(asUnsigned64(slot, what));
  }
}

function readPaginationKey(reader: StrictReader, what: string): unknown {
  const count = reader.readArrayHeader();
  const items: unknown[] = [];
  for (let i = 0; i < count; i += 1) {
    items.push(readDVal(reader, what));
  }
  return items;
}

function writePaginationKey(writer: WireWriter, raw: unknown, what: string): void {
  if (!Array.isArray(raw)) {
    throw new TypeError(`${what} requires an array of DVal seek values`);
  }
  writer.writeArrayHeader(raw.length);
  for (const item of raw) writeDVal(writer, item, what);
}

function readWriteSlotDVal(reader: StrictReader, field: RootStructField): unknown {
  return readWriteDVal(reader, field.wire);
}

function writeWriteSlotDVal(writer: WireWriter, field: RootStructField, raw: unknown): void {
  writeWriteDVal(writer, raw, field.wire);
}

function validateGroupByValue(value: Record<string, unknown>): void {
  const fields = value['fields'];
  const slots = value['output_slots'];
  if (!Array.isArray(fields) || !Array.isArray(slots)) {
    throw new WireStrictError('decode', 'GroupBy fields and output_slots must be arrays');
  }
  if (fields.length !== slots.length) {
    throw new WireStrictError('decode', 'GroupBy output_slots must align one-to-one with fields');
  }
  const seen = new Set<string>();
  for (const slot of slots) {
    const key = String(slot);
    if (seen.has(key)) {
      throw new WireStrictError('decode', 'GroupBy output slot must be unique per field');
    }
    seen.add(key);
  }
  for (const entry of fields) {
    if (!Array.isArray(entry) || entry.length === 0) {
      throw new WireStrictError('decode', 'GroupBy field path must not be empty');
    }
  }
}

const NUMERIC_READ_OVERRIDES: Readonly<Record<string, Readonly<Record<string, StructMemberReadOverride>>>> = {
  SelectItem: {
    path: (reader, field) => readFieldTargetValue(reader, `SelectItem.${field.wire}`),
    alias: (reader, field) => readOutputSlotValue(reader, `SelectItem.${field.wire}`),
  },
  SelectExpr: { path: (reader, field) => readFieldTargetValue(reader, `SelectExpr.${field.wire}`) },
  OrderByItem: { field: (reader, field) => readFieldTargetValue(reader, `OrderByItem.${field.wire}`) },
  GroupBy: {
    fields: (reader, field) => readGroupByFields(reader, `GroupBy.${field.wire}`),
    output_slots: (reader, field) => readGroupByOutputSlots(reader, `GroupBy.${field.wire}`),
  },
  DeleteSelect: { fields: (reader, field) => readReturningFields(reader, `DeleteSelect.${field.wire}`) },
  UpdateSelect: { fields: (reader, field) => readReturningFields(reader, `UpdateSelect.${field.wire}`) },
  InsertSelect: { fields: (reader, field) => readReturningFields(reader, `InsertSelect.${field.wire}`) },
  CompareDto: { other: (reader, field) => readIdPathValue(reader, `CompareDto.${field.wire}`) },
  ForeignKeyDto: {
    ref_field: (reader, field) => {
      const p = readIdPathValue(reader, `ForeignKeyDto.${field.wire}`);
      if (p.length !== 1) throw new WireStrictError('decode', 'ForeignKeyDto.ref_field must contain exactly one segment');
      return p;
    },
  },
  RemoveSchemaRuleOp: { path: (reader, field) => readIdPathValue(reader, `RemoveSchemaRuleOp.${field.wire}`) },
  Pagination: { key: (reader, field) => readPaginationKey(reader, `Pagination.${field.wire}`) },
  UpdateOp: { set: readWriteSlotDVal },
  SetOp: { key: readWriteSlotDVal, value: readWriteSlotDVal },
  ConstraintsDto: {
    one_of: (reader, field) => {
      if (reader.peekByte() === 0xc0) {
        reader.readNil();
        return null;
      }
      const count = reader.readArrayHeader();
      const items: unknown[] = [];
      for (let i = 0; i < count; i += 1) items.push(readDVal(reader, field.wire));
      return items;
    },
  },
};

const NUMERIC_WRITE_OVERRIDES: Readonly<Record<string, Readonly<Record<string, StructMemberWriteOverride>>>> = {
  SelectItem: {
    path: (writer, field, raw) => writeFieldTargetValue(writer, raw, `SelectItem.${field.wire}`),
    alias: (writer, field, raw) => writeOutputSlotValue(writer, raw, `SelectItem.${field.wire}`),
  },
  SelectExpr: { path: (writer, field, raw) => writeFieldTargetValue(writer, raw, `SelectExpr.${field.wire}`) },
  OrderByItem: { field: (writer, field, raw) => writeFieldTargetValue(writer, raw, `OrderByItem.${field.wire}`) },
  GroupBy: {
    fields: (writer, field, raw) => writeGroupByFields(writer, raw, `GroupBy.${field.wire}`),
    output_slots: (writer, field, raw) => writeGroupByOutputSlots(writer, raw, `GroupBy.${field.wire}`),
  },
  DeleteSelect: { fields: (writer, field, raw) => writeReturningFields(writer, raw, `DeleteSelect.${field.wire}`) },
  UpdateSelect: { fields: (writer, field, raw) => writeReturningFields(writer, raw, `UpdateSelect.${field.wire}`) },
  InsertSelect: { fields: (writer, field, raw) => writeReturningFields(writer, raw, `InsertSelect.${field.wire}`) },
  CompareDto: { other: (writer, field, raw) => writeIdPathValue(writer, raw, `CompareDto.${field.wire}`) },
  ForeignKeyDto: {
    ref_field: (writer, field, raw) => {
      if (!Array.isArray(raw) || raw.length !== 1) {
        throw new TypeError('ForeignKeyDto.ref_field must contain exactly one segment');
      }
      writeIdPathValue(writer, raw, `ForeignKeyDto.${field.wire}`);
    },
  },
  RemoveSchemaRuleOp: { path: (writer, field, raw) => writeIdPathValue(writer, raw, `RemoveSchemaRuleOp.${field.wire}`) },
  Pagination: { key: (writer, field, raw) => writePaginationKey(writer, raw, `Pagination.${field.wire}`) },
  UpdateOp: { set: writeWriteSlotDVal },
  SetOp: { key: writeWriteSlotDVal, value: writeWriteSlotDVal },
  ConstraintsDto: {
    one_of: (writer, field, raw) => {
      if (!Array.isArray(raw)) {
        throw new TypeError(`${field.wire} requires an array of DVal literals`);
      }
      writer.writeArrayHeader(raw.length);
      for (const item of raw) writeDVal(writer, item, field.wire);
    },
  },
};

const STRUCT_FIELD_OVERLAYS: Readonly<Record<string, readonly RootStructField[]>> = {
  GroupBy: [
    { index: 0, wire: 'fields', type: 'string-array', option: false, serde: [] },
    { index: 1, wire: 'having', type: 'Filter', option: true, dv: null, serde: [['default'], ['skip_serializing_if', 'Option::is_none']] },
    { index: 2, wire: 'output_slots', type: 'string-array', option: false, serde: [] },
  ],
};

function structMemberOverrides(type: string): Readonly<Record<string, StructMemberReadOverride>> | undefined {
  const base = type === 'InsertConflict' ? INSERT_CONFLICT_READERS : type === 'QueryResult' ? QUERY_RESULT_READERS : undefined;
  const num = NUMERIC_READ_OVERRIDES[type];
  if (base !== undefined && num !== undefined) return { ...base, ...num };
  return base ?? num;
}
function structMemberWriters(type: string): Readonly<Record<string, StructMemberWriteOverride>> | undefined {
  const base = type === 'InsertConflict' ? INSERT_CONFLICT_WRITERS : type === 'QueryResult' ? QUERY_RESULT_WRITERS : undefined;
  const num = NUMERIC_WRITE_OVERRIDES[type];
  if (base !== undefined && num !== undefined) return { ...base, ...num };
  return base ?? num;
}

function effectiveExtTable(type: string, extTable: ExtEnumTable): ExtEnumTable {
  // `SelectExpr` is a hand-written map-only visitor: nil/array/scalar/empty
  // map/unknown id/multi-entry are the serde `decode` class
  // (`select_expr_tests.rs` 134-188).
  if (type === 'SelectExpr') return { ...extTable, plain: true };
  if (type !== 'DdlOpKind') return extTable;
  return {
    ...extTable,
    variants: extTable.variants.map((variant) => (variant.wire === 'other' ? { ...variant, unit: true, fields: [] } : variant)),
  };
}

/** `AggregateField::Field` payload: the numeric `u64-array` IdPath grammar. */
function numericPayloadField(type: string, field: RootStructField): RootStructField {
  return type === 'AggregateField' && field.type === 'string-array' ? { ...field, type: 'u64-array' } : field;
}

const EXT_ENUM_DECODE_TABLES = new Map<string, CachedExtTable>();

function extEnumDecodeTable(type: string, extTable: ExtEnumTable): CachedExtTable {
  const cached = EXT_ENUM_DECODE_TABLES.get(type);
  if (cached !== undefined) {
    return cached;
  }
  const effective = effectiveExtTable(type, extTable);
  const variants: CachedExtVariant[] = effective.variants.map((variant) => {
    if (variant.unit) {
      return { id: variant.index, unit: true as const };
    }
    // Round C4c-1: a NEWTYPE variant's payload is the single inner value
    // (the one-entry map `{id: payload}`, pinned by
    // `converted/read_side/untagged/aggregate_field_tests.rs` lines 15-27:
    // `Field(["x"])` = `81 00 91 a1 78`, `All` = bare `01`).
    if (variant.newtype === true) {
      const field = numericPayloadField(type, variant.fields[0]!);
      return {
        id: variant.index,
        unit: false as const,
        readPayload: (payloadReader: StrictReader, depth: number) => {
          const value = readFieldValue(payloadReader, field, SLICE_CODEC, depth);
          return { [field.wire]: value } as Record<string, unknown>;
        },
      };
    }
    const fields = STRUCT_FIELD_OVERLAYS[type] ?? variant.fields;
    return {
      id: variant.index,
      unit: false as const,
      readPayload: (payloadReader: StrictReader, depth: number): Record<string, unknown> =>
        // Deny gates THIS frame's unknowns; the reply scope inherits.
        readStructPayload(payloadReader, fields, SLICE_CODEC, depth, extTable.deny, type, structMemberOverrides(type)),
    };
  });
  const rowById = new Map<number, ExtEnumVariantRow>();
  for (const row of effective.variants) {
    rowById.set(row.index, row);
  }
  const built: CachedExtTable = { variants: Object.freeze(variants), rowById };
  EXT_ENUM_DECODE_TABLES.set(type, built);
  return built;
}

/** Read one slice-typed value; lane #2618: the reader's reply scope
 * (`StrictReader.tolerant`) decides whether unknown members skip. An
 * explicit `true` enters the scope for this one value; `false` is never forced. */
export function readSliceValue(reader: StrictReader, type: string, depth: number, tolerant = reader.tolerant): unknown {
  if (depth <= 0) {
    throw depthError(type);
  }
  if (tolerant && !reader.tolerant) {
    return reader.inReplyScope((r) => readSliceValue(r, type, depth));
  }
  if (isSliceAdapter(type)) {
    // Lane #2618: the EXPLICIT tolerance reaches the adapter (strict frame in a reply still refuses).
    return getAdapter(type).read(reader, depth, tolerant);
  }
  const enumVariants = Object.hasOwn(ENUMS, type) ? ENUMS[type] : undefined;
  if (enumVariants !== undefined) {
    // Rust parity: the declaration index as an unsigned integer; a negative
    // or out-of-range index is the Rust decoder's `decode` class.
    const index = reader.readU64();
    if (index < 0n || index >= BigInt(enumVariants.length)) {
      throw new WireStrictError('decode', `${type} variant index ${index} outside the declaration order`);
    }
    return enumVariants[Number(index)];
  }
  if (isSliceSparseEnum(type)) {
    // The wire carries the EXPLICIT variant id; a retired id is a HOLE (the `decode` class, never a neighbor).
    const id = reader.readU64();
    if (id < 0n || id > BigInt(Number.MAX_SAFE_INTEGER)) {
      throw new WireStrictError('decode', `${type} variant id ${id} outside the sparse id table`);
    }
    const { wireById } = sparseEnumTable(type);
    const wire = wireById.get(Number(id));
    if (wire === undefined) {
      throw new WireStrictError('decode', `${type} variant id ${id} is not in the sparse id table`);
    }
    return wire;
  }
  const extTable = Object.hasOwn(EXT_ENUMS, type) ? effectiveExtTable(type, EXT_ENUMS[type]!) : undefined;
  if (extTable !== undefined) {
    // The Rust externally tagged grammar (`shamir-wire-derive/src/lib.rs`
    // lines 219-256) via the shared `readExternalEnum` helper: a bare id only
    // for a unit variant, `{id: nil}` decodes a unit variant, a one-entry map
    // `{id: payload}` carries a struct variant, and every error class matches
    // the Rust decoder at ANY depth (`entry.rs` maps the generated visitor's
    // error strings). For a `plain: true` table the option below ALSO flips
    // the plain-Serde class set (`readExternalEnum` doc comment): unknown
    // unsigned ids and the empty-map/bare-payload-id/multi-entry-map shape
    // sites are `decode`, per the same converted oracles. The immutable
    // per-type rows come from the once-built cache (`extEnumDecodeTable`);
    // only the per-call `depth` seam is rebuilt here, closing over nothing
    // but `depth` and the cached row.
    const cachedTable = extEnumDecodeTable(type, extTable);
    const variants: ExternalEnumVariant<Record<string, unknown>>[] = cachedTable.variants.map((variant) =>
      variant.unit
        ? { id: variant.id, unit: true as const }
        : {
            id: variant.id,
            unit: false as const,
            readPayload: (payloadReader: StrictReader) => variant.readPayload(payloadReader, depth - 1),
          },
    );
    const decoded = readExternalEnum(
      reader,
      variants,
      type,
      extTable.plain === true
        ? { unknownUnsignedIdentifier: 'decode' }
        : type === 'AggregateField'
          ? { barePayloadIdentifier: 'invalid-identifier' }
          : undefined,
    );
    const row = cachedTable.rowById.get(decoded.id);
    if (row === undefined) {
      throw new WireStrictError('decode', `${type} variant id ${decoded.id} outside the declaration order`);
    }
    const payload = decoded.value as Record<string, unknown> | undefined;
    if (row.unit) {
      return row.wire;
    }
    return { variant: row.wire, ...(payload ?? {}) };
  }
  const inner = Object.hasOwn(NEWTYPES, type) ? NEWTYPES[type] : undefined;
  if (inner !== undefined) {
    return readTerminalValue(reader, pseudoField(inner, type));
  }
  const table = Object.hasOwn(STRUCTS, type) ? STRUCTS[type] : undefined;
  if (table !== undefined) {
    // Rust parity for the scalar/positional header cases is enforced by
    // `readStructPayload` itself (header read only): a scalar where the keyed
    // nested struct is expected is `decode`, a positional array keeps its
    // `positional-struct` class, and a child member's `invalid-shape` is
    // preserved.
    const fields = STRUCT_FIELD_OVERLAYS[type] ?? table.fields;
    // Deny gates this frame's unknowns; the reader's reply scope inherits.
    const value = readStructPayload(reader, fields, SLICE_CODEC, depth - 1, table.deny, type, structMemberOverrides(type));
    // Rust parity: `InsertOp::deserialize` runs `validate_insert_record` on
    // every record BIN (`types.rs` line 295), so a non-literal, non-template
    // record is the serde `custom` error — the `decode` class.
    if (type === 'GroupBy') {
      validateGroupByValue(value as Record<string, unknown>);
    }
    if (type === 'Select') {
      validateSelectValue(value as Record<string, unknown>);
    }
    if (type === 'InsertOp') {
      validateInsertOpRecords((value as Record<string, unknown>)['records_idmsgpack']);
    }
    return value;
  }
  throw new TypeError(`${type} is not a slice type of the wire dictionary`);
}

/** Write one slice-typed value with the remaining `depth` budget. */
export function writeSliceValue(writer: WireWriter, type: string, value: unknown, depth: number): void {
  if (depth <= 0) {
    throw new TypeError(`${type}: nested slice depth budget exceeded`);
  }
  if (isSliceAdapter(type)) {
    getAdapter(type).write(writer, value, depth);
    return;
  }
  const enumVariants = Object.hasOwn(ENUMS, type) ? ENUMS[type] : undefined;
  if (enumVariants !== undefined) {
    if (typeof value !== 'string' || !enumVariants.includes(value)) {
      throw new TypeError(`${type} requires one of the wire variant names ${JSON.stringify(enumVariants)}`);
    }
    writer.writeUnsigned(enumVariants.indexOf(value));
    return;
  }
  if (isSliceSparseEnum(type)) {
    // The named form writes the EXPLICIT id; an unknown wire name is refused.
    if (typeof value !== 'string') {
      throw new TypeError(`${type} requires a wire variant name of the sparse id table`);
    }
    const { idByWire } = sparseEnumTable(type);
    const id = idByWire.get(value);
    if (id === undefined) {
      throw new TypeError(`${type} variant "${value}" is not in the sparse id table`);
    }
    writer.writeUnsigned(id);
    return;
  }
  const extTable = Object.hasOwn(EXT_ENUMS, type) ? effectiveExtTable(type, EXT_ENUMS[type]!) : undefined;
  if (extTable !== undefined) {
    // Named-form shape (see the module doc): a unit variant is the bare wire
    // string; a struct variant is the discriminated object
    // `{ variant: <wire>, ...members }`.
    if (typeof value === 'string') {
      const unit = extTable.variants.find((candidate) => candidate.unit && candidate.wire === value);
      if (unit === undefined) {
        throw new TypeError(`${type} requires a unit variant wire name or a "variant"-discriminated object`);
      }
      writer.writeUnsigned(unit.index);
      return;
    }
    if (typeof value !== 'object' || value === null || Array.isArray(value)) {
      throw new TypeError(`${type} requires a unit variant wire name or a "variant"-discriminated object`);
    }
    const record = value as Record<string, unknown>;
    const variantName = record['variant'];
    if (typeof variantName !== 'string') {
      throw new TypeError(`${type} struct-variant value must carry the "variant" discriminator as a string`);
    }
    const row = extTable.variants.find((candidate) => !candidate.unit && candidate.wire === variantName);
    if (row === undefined) {
      throw new TypeError(`${type} requires the "variant" discriminator to name a struct variant`);
    }
    const payload: Record<string, unknown> = { ...record };
    delete payload['variant'];
    const fields = STRUCT_FIELD_OVERLAYS[type] ?? row.fields;
    writer.writeMapHeader(1);
    writer.writeUnsigned(row.index);
    // Round C4c-1: a NEWTYPE variant writes its single member value (the
    // `{id: payload}` form); a struct variant writes the keyed member map.
    if (row.newtype === true) {
      const field = numericPayloadField(type, row.fields[0]!);
      // A newtype payload carries exactly one member; a named-form value with
      // any other key is the same strictness as struct variants
      // (`writeStructPayload` rejects undeclared named-form fields).
      for (const key of Object.keys(payload)) {
        if (key !== field.wire) {
          throw new WireStrictError('invalid-shape', `named-form value has undeclared struct field "${key}"`);
        }
      }
      const raw = payload[field.wire];
      if (field.option && (raw === null || raw === undefined)) {
        writer.writeNil();
        return;
      }
      if (raw === undefined) {
        throw new TypeError(`${type} variant "${row.wire}" requires the member "${field.wire}"`);
      }
      writeBaseValue(writer, field, raw, SLICE_CODEC, depth - 1);
      return;
    }
    writeStructPayload(writer, fields, payload, SLICE_CODEC, depth - 1, structMemberWriters(type));
    return;
  }
  const inner = Object.hasOwn(NEWTYPES, type) ? NEWTYPES[type] : undefined;
  if (inner !== undefined) {
    writeTerminalValue(writer, pseudoField(inner, type), value);
    return;
  }
  const table = Object.hasOwn(STRUCTS, type) ? STRUCTS[type] : undefined;
  if (table !== undefined) {
    if (typeof value !== 'object' || value === null || Array.isArray(value)) {
      throw new TypeError(`${type} requires an object named-form value`);
    }
    // Rust parity: `InsertOp::serialize` validates every record BIN before
    // emitting (`types.rs` lines 525-533), so the write side refuses a
    // non-literal, non-template record with the same `decode` class.
    if (type === 'InsertOp') {
      validateInsertOpRecords((value as Record<string, unknown>)['records_idmsgpack']);
    }
    if (type === 'GroupBy') {
      validateGroupByValue(value as Record<string, unknown>);
    }
    if (type === 'Select') {
      validateSelectValue(value as Record<string, unknown>);
    }
    const fields = STRUCT_FIELD_OVERLAYS[type] ?? table.fields;
    writeStructPayload(writer, fields, value as Record<string, unknown>, SLICE_CODEC, depth - 1, structMemberWriters(type));
    return;
  }
  if (isSliceAdapter(type)) {
    // Same dispatch as `readSliceValue`: the registry owns the type, the
    // remaining depth budget is handed on unchanged.
    getAdapter(type).write(writer, value, depth);
    return;
  }
  throw new TypeError(`${type} is not a slice type of the wire dictionary`);
}

export const SLICE_CODEC: SliceCodec = {
  owns: (type: string) =>
    isSliceEnum(type) || isSliceSparseEnum(type) || isSliceExtEnum(type) || isSliceNewtype(type) || isSliceStruct(type) || isSliceAdapter(type),
  read: readSliceValue,
  write: writeSliceValue,
};
// Publish the codec to the adapters' deferred holder (see
// `adapters/slice-codec.ts`): the `TransactionInfo` adapter reads its
// `Option<VisibilityState>` member through it, and publishing here (after
// the codec literal above) breaks the registry import cycle.
publishSliceCodec(SLICE_CODEC);

/** The depth budget a root payload reader/writer must hand to the codec. */
export function sliceDepthBudget(): number {
  return SLICE_DEPTH_BUDGET;
}
