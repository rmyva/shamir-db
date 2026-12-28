/**
 * The `FieldRuleDto` adapter (round C4k, task #2030 / prompt 277): the
 * hand-written mode-aware serde pair of the schema rule DTO
 * (`crates/query/shamir-query-types/src/admin/types/db/schema_ops.rs`).
 * The wire (numeric) form is the FLAT 21-field `FieldRuleWire` map — ids
 * 0..20 in its declaration order (`path=0 .. auto_now_add=20`, a map16
 * header above 15 entries) — never the flattened named object; the adapter
 * owns ONLY that numeric form.
 *
 * Exact golden literals (`converted/ddl_side/field_rule_tests.rs`;
 * `SIMPLE`/`KEYSET_MIN`/`FULL` are enforced against the REAL encoder by
 * `wire_encode` in `field_rule_numeric_simple_oracles_round_trip` lines
 * 290-353 and `field_rule_numeric_full_round_trip_and_absence` lines
 * 357-446, while `MINIMAL_NUMERIC` is DECODER coverage only):
 * - `MINIMAL_NUMERIC` lines 117-121: `82 00 91 a1 61 01 a3 "int"` (10
 *   bytes, only ids 0 and 1);
 * - `SIMPLE_NUMERIC` lines 94-100: ids 0, 1, 3, 10 (20 bytes);
 * - `KEYSET_MIN_NUMERIC` lines 106-112: ids 0, 1, 2, 6 (22 bytes, the
 *   `min` payload is the slice `NumDto` one-entry map `{0: 5}`);
 * - `FULL_NUMERIC` lines 175-199: all 21 ids, `de 00 15` map16 header (82
 *   bytes; `one_of` is an array of raw `QueryValue` values, `default` the
 *   one-entry `FilterValue` payload map `{2: 42}`, `compare` the slice
 *   `CompareDto` `{0: ["b"], 1: ">"}`, `foreign_key` the slice
 *   `ForeignKeyDto` with `on_update: NoAction` skipped).
 *
 * Member grammar (schema_ops.rs, the `FieldRuleWire` declaration order):
 * every `Option` member is skipped when `None` and decodes `null`; the
 * `bool` flags `keyset_safe`/`auto_now`/`auto_now_add` are skipped when
 * `false` and decode `false`. Nested members resolve through the runtime
 * registry / published slice codec: `NumDto`, `CompareDto`,
 * `ForeignKeyDto` are slice types, `QueryValue` and `FilterValue` are
 * adapter-owned data terminals.
 *
 * Named-form TS value: an object with ALL 21 snake_case members in
 * declaration order (`path`, `type`, `keyset_safe`, `required`, `nullable`,
 * `unsigned`, `min`, `max`, `len`, `max_len`, `min_len`, `one_of`,
 * `default`, `array_of`, `scalar`, `format`, `compare`, `foreign_key`,
 * `unique`, `auto_now`, `auto_now_add`); absent `None`/`false` members are
 * `null`/`false`, so the object is total and canonical on re-encode. The
 * encoder omits exactly those members (the golden omission rule).
 */

import { WireStrictError } from '../../../primitives/errors.js';
import { normalizeInt } from '../../../root/common.js';
import { sliceCodec } from '../../slice-codec.js';
import { type StrictReader } from '../../../primitives/reader.js';
import type { WireWriter } from '../../../primitives/writer.js';
import type { WireDictAdapter } from '../../adapter.js';
import { FILTER_VALUE_ADAPTER, readFilterValueInto } from '../c4e/filter-value.js';
import { isQueryValueMap, QUERY_VALUE_ADAPTER } from '../c4j/query-value.js';
import { writeGeneralDVal } from '../c4e/dval.js';

/** Member ids of the flat `FieldRuleWire` wire form (declaration order). */
const PATH = 0;
const TYPE = 1;
const KEYSET_SAFE = 2;
const REQUIRED = 3;
const NULLABLE = 4;
const UNSIGNED = 5;
const MIN = 6;
const MAX = 7;
const LEN = 8;
const MAX_LEN = 9;
const MIN_LEN = 10;
const ONE_OF = 11;
const DEFAULT = 12;
const ARRAY_OF = 13;
const SCALAR = 14;
const FORMAT = 15;
const COMPARE = 16;
const FOREIGN_KEY = 17;
const UNIQUE = 18;
const AUTO_NOW = 19;
const AUTO_NOW_ADD = 20;
const MEMBER_COUNT = 21;

/** The snake_case member wires in declaration order (the named-form keys). */
const MEMBER_WIRES: readonly string[] = [
  'path', 'type', 'keyset_safe', 'required', 'nullable', 'unsigned', 'min', 'max',
  'len', 'max_len', 'min_len', 'one_of', 'default', 'array_of', 'scalar', 'format',
  'compare', 'foreign_key', 'unique', 'auto_now', 'auto_now_add',
];

/** The `Option` member ids (decode `null`, skipped when `None`). */
const OPTION_IDS: ReadonlySet<number> = new Set([
  REQUIRED, NULLABLE, UNSIGNED, MIN, MAX, LEN, MAX_LEN, MIN_LEN, ONE_OF, DEFAULT,
  ARRAY_OF, SCALAR, FORMAT, COMPARE, FOREIGN_KEY, UNIQUE,
]);

/** The `bool` flag member ids (decode `false`, skipped when `false`). */
const FLAG_IDS: ReadonlySet<number> = new Set([KEYSET_SAFE, AUTO_NOW, AUTO_NOW_ADD]);

function decodeError(message: string): WireStrictError {
  return new WireStrictError('decode', `FieldRuleDto: ${message}`);
}

/** Remap a scalar-at-struct-site header error to the `decode` class. */
function readWireStructHeader(reader: StrictReader, what: string): number {
  try {
    return reader.readStructHeader();
  } catch (error) {
    if (error instanceof WireStrictError && error.kind === 'invalid-shape') {
      throw new WireStrictError('decode', `${what}: wire struct must be a keyed map, not a scalar`);
    }
    throw error;
  }
}

function requireString(value: unknown, wire: string): string {
  if (typeof value !== 'string') throw new TypeError(`FieldRuleDto: member "${wire}" requires a string`);
  return value;
}

function requireBool(value: unknown, wire: string): boolean {
  if (typeof value !== 'boolean') throw new TypeError(`FieldRuleDto: member "${wire}" requires a boolean`);
  return value;
}

/** Read the numeric `IdPath` grammar: nonempty, nonzero u64 segments. */
function readIdPath(reader: StrictReader, what: string): Array<number | bigint> {
  const count = reader.readArrayHeader();
  if (count === 0) {
    throw decodeError(`${what}: field path must not be empty`);
  }
  const segments: Array<number | bigint> = [];
  for (let i = 0; i < count; i += 1) {
    const seg = reader.readU64();
    if (seg === 0n) {
      throw decodeError(`${what}: field id must be nonzero`);
    }
    segments.push(normalizeInt(seg));
  }
  return segments;
}

/** Write the numeric `IdPath` grammar: nonempty, nonzero u64 segments. */
function writeIdPath(writer: WireWriter, value: unknown, what: string): void {
  if (!Array.isArray(value) || value.length === 0) {
    throw new TypeError(`FieldRuleDto: member "${what}" requires a nonempty array of field ids`);
  }
  writer.writeArrayHeader(value.length);
  for (const seg of value) {
    if (typeof seg !== 'number' && typeof seg !== 'bigint') {
      throw new TypeError(`FieldRuleDto: member "${what}" requires unsigned field-id integers`);
    }
    const id = typeof seg === 'number' ? BigInt(seg) : seg;
    if (id <= 0n || id > 0xffffffffffffffffn) {
      throw new TypeError(`FieldRuleDto: member "${what}" requires nonzero unsigned 64-bit field ids`);
    }
    writer.writeUnsigned(id);
  }
}

/** Whether a literal holds a map at any depth. */
function hasMap(value: unknown): boolean {
  return Array.isArray(value) ? value.some(hasMap) : isQueryValueMap(value);
}

/** Read one option-slot value, or `null` at the numeric nil. */
function readOption(reader: StrictReader, readPresent: () => unknown): unknown {
  if (reader.peekByte() === 0xc0) {
    reader.readNil();
    return null;
  }
  return readPresent();
}

/** Encode one present member value (no nil: callers skip absent members). */
function writeMember(writer: WireWriter, id: number, value: unknown, budget: number): void {
  switch (id) {
    case PATH: {
      writeIdPath(writer, value, 'path');
      return;
    }
    case TYPE:
      writer.writeStr(requireString(value, 'type'));
      return;
    case KEYSET_SAFE:
    case AUTO_NOW:
    case AUTO_NOW_ADD:
      writer.writeBool(requireBool(value, MEMBER_WIRES[id]!));
      return;
    case REQUIRED:
    case NULLABLE:
    case UNSIGNED:
    case UNIQUE:
      writer.writeBool(requireBool(value, MEMBER_WIRES[id]!));
      return;
    case MIN:
    case MAX:
      sliceCodec().write(writer, 'NumDto', value, budget);
      return;
    case LEN:
    case MAX_LEN:
    case MIN_LEN: {
      if (typeof value !== 'number' && typeof value !== 'bigint') {
        throw new TypeError(`FieldRuleDto: member "${MEMBER_WIRES[id]}" requires a number or bigint`);
      }
      writer.writeUnsigned(value);
      return;
    }
    case ONE_OF: {
      if (!Array.isArray(value)) throw new TypeError('FieldRuleDto: member "one_of" requires an array of QueryValue values');
      writer.writeArrayHeader(value.length);
      for (const item of value) {
        // A map is a `DVal` map: BIN field-id keys, names are refused.
        if (hasMap(item)) writeGeneralDVal(writer, item, 'FieldRuleDto.one_of');
        else QUERY_VALUE_ADAPTER.write(writer, item, budget);
      }
      return;
    }
    case DEFAULT:
      FILTER_VALUE_ADAPTER.write(writer, value, budget);
      return;
    case ARRAY_OF:
    case SCALAR:
    case FORMAT:
      writer.writeStr(requireString(value, MEMBER_WIRES[id]!));
      return;
    case COMPARE:
      sliceCodec().write(writer, 'CompareDto', value, budget);
      return;
    case FOREIGN_KEY:
      sliceCodec().write(writer, 'ForeignKeyDto', value, budget);
      return;
    default:
      throw new TypeError(`FieldRuleDto: unknown member id ${id}`);
  }
}

/** The shared core of the two read modes. STRICT (`tolerant = false`, the
 * adapter and every request/standalone site): the `FieldRuleWire`
 * `deny_unknown_fields` rule of schema_ops.rs — an unknown member id is the
 * `decode` class. TOLERANT (`readFieldRuleReply`, the REPLY context of the
 * typed receipts 18/25, lane #2618): a SUCCESS REPLY may gain optional
 * members within one query-version major — an unknown member id is SKIPPED
 * (its whole value, containers included, drained with the remaining depth
 * budget); a repeated id, known or unknown, is the `decode` refusal either
 * way (the `readFieldMap` semantics of the typed-reply families). Both
 * modes keep `path` and `type` required, and the nested
 * `CompareDto`/`ForeignKeyDto` constraints ride the slice codec with the
 * same mode as this frame (Rust now tolerates them in replies too,
 * schema_ops.rs:391,435). */
function readStruct(reader: StrictReader, budget: number, tolerant: boolean): unknown {
  if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
  const count = readWireStructHeader(reader, 'FieldRuleDto');
  const seen = new Set<number | bigint>();
  const values = new Map<number, unknown>();
  for (let i = 0; i < count; i += 1) {
    const key = reader.readIdentifier('FieldRuleDto');
    if (seen.has(key)) throw decodeError(`duplicate member index ${String(key)}`);
    seen.add(key);
    if (typeof key !== 'number' || !Number.isInteger(key) || key < 0 || key >= MEMBER_COUNT) {
      if (!tolerant) throw decodeError(`unknown member index ${String(key)}`);
      reader.skipUnknownValue('FieldRuleDto');
      continue;
    }
    switch (key) {
      case PATH: {
        values.set(key, readIdPath(reader, 'FieldRuleDto.path'));
        break;
      }
      case TYPE:
        values.set(key, reader.readStr());
        break;
      case KEYSET_SAFE:
      case AUTO_NOW:
      case AUTO_NOW_ADD:
        values.set(key, reader.readBool());
        break;
      case REQUIRED:
      case NULLABLE:
      case UNSIGNED:
      case UNIQUE:
        values.set(key, readOption(reader, () => reader.readBool()));
        break;
      case MIN:
      case MAX:
        values.set(key, readOption(reader, () => sliceCodec().read(reader, 'NumDto', budget)));
        break;
      case LEN:
      case MAX_LEN:
      case MIN_LEN:
        values.set(key, readOption(reader, () => normalizeInt(reader.readU64())));
        break;
      case ONE_OF: {
        values.set(key, readOption(reader, () => {
          const n = reader.readArrayHeader();
          const items: unknown[] = [];
          for (let j = 0; j < n; j += 1) items.push(QUERY_VALUE_ADAPTER.read(reader, budget));
          return items;
        }));
        break;
      }
      case DEFAULT:
        // Lane #2618: the reply-context read skips an unknown member inside
        // the `Single<T>` payload map (and the QueryRef `RefStep` map),
        // mirroring the Rust scope at the typed-reply boundary; the strict
        // read stays the default for standalone decode.
        values.set(key, readOption(reader, () => readFilterValueInto(reader, budget, tolerant)));
        break;
      case ARRAY_OF:
      case SCALAR:
      case FORMAT:
        values.set(key, readOption(reader, () => reader.readStr()));
        break;
      case COMPARE:
        values.set(key, readOption(reader, () => sliceCodec().read(reader, 'CompareDto', budget, tolerant)));
        break;
      case FOREIGN_KEY:
        values.set(key, readOption(reader, () => sliceCodec().read(reader, 'ForeignKeyDto', budget, tolerant)));
        break;
      default:
        throw decodeError(`unknown member index ${key}`);
    }
  }
  // REQUIRED members: Rust `FieldRuleWire` declares `path` and `type` as
  // required (schema_ops.rs lines 71-73) — a map missing either id is the
  // serde `missing_field` error, the `decode` class (never a synthesized
  // default).
  if (!seen.has(PATH)) throw decodeError('missing required member index 0 (path)');
  if (!seen.has(TYPE)) throw decodeError('missing required member index 1 (type)');
  // Absent members decode to their Rust defaults: `None` → `null`,
  // `false` → `false` (field_rule_tests.rs
  // `field_rule_numeric_full_round_trip_and_absence`, lines 388-436).
  const out: Record<string, unknown> = {};
  for (let id = 0; id < MEMBER_COUNT; id += 1) {
    if (seen.has(id)) {
      out[MEMBER_WIRES[id]!] = values.get(id);
      continue;
    }
    out[MEMBER_WIRES[id]!] = OPTION_IDS.has(id) ? null : FLAG_IDS.has(id) ? false : '';
  }
  return out;
}

/** The REPLY-context read of the typed receipts 18/25 (`fieldRuleVec`):
 * unknown member ids are skipped, duplicates refused, depth respected. The
 * standalone adapter `read` above stays strict. */
export function readFieldRuleReply(reader: StrictReader, budget: number): unknown {
  return readStruct(reader, budget, true);
}

export const FIELD_RULE_DTO_ADAPTER: WireDictAdapter = {
  typeName: 'FieldRuleDto',

  // Lane #2618: the registered adapter INHERITS the reader's reply scope
  // (defaulting `tolerant` to `reader.tolerant`) instead of forcing the
  // strict mode: a FieldRuleDto nested inside a success reply (receipt 18/25
  // payloads) tolerates an unknown member exactly like `readFieldRuleReply`,
  // while the strict request/standalone sites stay on `deny_unknown_fields`.
  read(reader: StrictReader, budget: number, tolerant = reader.tolerant): unknown {
    return readStruct(reader, budget, tolerant);
  },

  write(writer: WireWriter, value: unknown, budget: number): void {
    if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
    if (typeof value !== 'object' || value === null || Array.isArray(value)) {
      throw new TypeError('FieldRuleDto: named-form value must be an object');
    }
    const record = value as Record<string, unknown>;
    // Written members, in declaration order: `path` and `type` always; every
    // `Option` when not `null`; every flag when `true` (the golden omission
    // rule: SIMPLE_NUMERIC has no id 2, FULL_NUMERIC has all 21 ids).
    const present: number[] = [];
    for (let id = 0; id < MEMBER_COUNT; id += 1) {
      const raw = record[MEMBER_WIRES[id]!];
      if (id === PATH || id === TYPE) {
        present.push(id);
        continue;
      }
      if (OPTION_IDS.has(id)) {
        if (raw !== null && raw !== undefined) present.push(id);
        continue;
      }
      if (raw === true) present.push(id);
    }
    writer.writeMapHeader(present.length);
    for (const id of present) {
      writer.writeUnsigned(id);
      writeMember(writer, id, record[MEMBER_WIRES[id]!], budget);
    }
  },
};
