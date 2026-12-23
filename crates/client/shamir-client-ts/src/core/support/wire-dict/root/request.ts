import { DB_REQUEST_IDS, DB_REQUEST_PAYLOAD_ENUMS, DB_REQUEST_PAYLOAD_FIELDS } from '../ids/generated/ids.gen.js';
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
  payloadEnumReadersFromTables,
  payloadEnumEncodersFromTables,
  payloadReadersFromTables,
} from './payload.js';
import { SLICE_CODEC } from './nested.js';
import { SLICE_DEPTH_BUDGET } from '../primitives/reader.js';
import { REQUEST_DEPTH_BUDGET } from '../primitives/slice-depth.js';
import { WireStrictError } from '../primitives/errors.js';
import type { StrictReader } from '../primitives/reader.js';
import type { WireWriter } from '../primitives/writer.js';

// ---------------------------------------------------------------------------
// GetRecord (numeric round). The generated `DB_REQUEST_PAYLOAD_FIELDS
// ['get_record']` table predates the scope fence: the Rust variant
// (db_message.rs GetRecord) gained the mandatory member 4 `scopes`
// (`with = "scope_table_wire"`: an array of exact 2-tuples
// `[repo: str, incarnation: bin16]`), and member 3 `key` is the STRICT
// `record_id_wire` form — a msgpack bin-8 (0xc4) of exactly 16 bytes,
// never str/array. Because `ids/generated` is read-only, the variant is
// implemented locally here as a full payload reader/encoder override.
// ---------------------------------------------------------------------------

const GET_RECORD_STRINGS: readonly string[] = Object.freeze(['db', 'repo', 'table']);

function decodeFail(message: string): never {
  throw new WireStrictError('decode', message);
}

function shapeFail(message: string): never {
  throw new WireStrictError('invalid-shape', message);
}

/** Strict bin16 (`Incarnation` / `record_id_wire`): bin markers only, the
 * payload exactly 16 bytes; everything else is the `decode` class. */
function readBin16(reader: StrictReader, what: string): Uint8Array {
  const marker = reader.peekByte();
  if (marker !== 0xc4 && marker !== 0xc5 && marker !== 0xc6) {
    decodeFail(`${what} requires a msgpack bin, got marker ${marker === undefined ? 'end of input' : '0x' + marker.toString(16)}`);
  }
  const raw = reader.readBin();
  if (raw.length !== 16) decodeFail(`${what} must carry exactly 16 bytes, got ${raw.length}`);
  return raw;
}

interface ScopeTableValue {
  readonly repo: string;
  readonly incarnation: Uint8Array;
}

function readScopeTable(reader: StrictReader): ScopeTableValue {
  const count = reader.readArrayHeader();
  if (count !== 2) decodeFail(`scope entry must carry exactly 2 elements, got ${count}`);
  return { repo: reader.readStr(), incarnation: readBin16(reader, 'scope incarnation') };
}

function readGetRecord(reader: StrictReader): Record<string, unknown> {
  const count = reader.readStructHeader();
  const seen = new Set<number>();
  const members = new Map<number, unknown>();
  for (let i = 0; i < count; i += 1) {
    const key = reader.readIdentifier('get_record member key');
    const index = typeof key === 'bigint' ? Number(key) : key;
    if (typeof index !== 'number' || !Number.isInteger(index) || index < 0) {
      decodeFail('get_record member key must use an unsigned MessagePack integer');
    }
    if (seen.has(index)) decodeFail(`duplicate get_record member index ${index}`);
    seen.add(index);
    if (index <= 2) {
      members.set(index, reader.readStr());
    } else if (index === 3) {
      // `record_id_wire`: the preflight pins EXACTLY bin-8 (0xc4) with a
      // 16-byte payload; every other marker is the `decode` class.
      const marker = reader.peekByte();
      if (marker !== 0xc4) {
        decodeFail(`get_record key requires a msgpack bin-8, got marker ${marker === undefined ? 'end of input' : '0x' + marker.toString(16)}`);
      }
      const raw = reader.readBin();
      if (raw.length !== 16) decodeFail(`get_record key must carry exactly 16 bytes, got ${raw.length}`);
      members.set(3, raw);
    } else if (index === 4) {
      const length = reader.readArrayHeader();
      const scopes: ScopeTableValue[] = [];
      for (let s = 0; s < length; s += 1) scopes.push(readScopeTable(reader));
      members.set(4, scopes);
    } else {
      // serde's derived variant struct ignores an unknown member no field
      // owns (its value is still fully parsed).
      reader.skipValue(undefined, 'get_record member');
    }
  }
  const out: Record<string, unknown> = {};
  for (const [index, wire] of GET_RECORD_STRINGS.entries()) {
    const value = members.get(index);
    if (value === undefined) decodeFail(`missing get_record member "${wire}" at index ${index}`);
    out[wire] = value;
  }
  const key = members.get(3);
  if (key === undefined) decodeFail('missing get_record member "key" at index 3');
  out['key'] = key;
  const scopes = members.get(4);
  if (scopes === undefined) decodeFail('missing get_record member "scopes" at index 4');
  out['scopes'] = scopes;
  return out;
}

function writeGetRecord(writer: WireWriter, value: unknown): void {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new TypeError('get_record requires an object named-form value');
  }
  const record = value as Record<string, unknown>;
  for (const wire of Object.keys(record)) {
    if (wire !== 'db' && wire !== 'repo' && wire !== 'table' && wire !== 'key' && wire !== 'scopes') {
      shapeFail(`named-form value has undeclared struct field "${wire}"`);
    }
  }
  for (const wire of GET_RECORD_STRINGS) {
    if (typeof record[wire] !== 'string') {
      throw new TypeError(`get_record member "${wire}" requires a string`);
    }
  }
  const key = record['key'];
  if (!(key instanceof Uint8Array) || key.length !== 16) {
    throw new TypeError('get_record member "key" requires a 16-byte Uint8Array');
  }
  const scopes = record['scopes'];
  if (!Array.isArray(scopes)) {
    throw new TypeError('get_record member "scopes" requires an array of scope entries');
  }
  writer.writeMapHeader(5);
  for (const [index, wire] of GET_RECORD_STRINGS.entries()) {
    writer.writeUnsigned(index);
    writer.writeStr(record[wire] as string);
  }
  writer.writeUnsigned(3);
  writer.writeBin(key);
  writer.writeUnsigned(4);
  writer.writeArrayHeader(scopes.length);
  for (const scope of scopes) {
    if (typeof scope !== 'object' || scope === null || Array.isArray(scope)) {
      throw new TypeError('scope entry requires a { repo, incarnation } object');
    }
    const entry = scope as Record<string, unknown>;
    if (typeof entry['repo'] !== 'string') throw new TypeError('scope entry "repo" requires a string');
    const incarnation = entry['incarnation'];
    if (!(incarnation instanceof Uint8Array) || incarnation.length !== 16) {
      throw new TypeError('scope entry "incarnation" requires a 16-byte Uint8Array');
    }
    writer.writeArrayHeader(2);
    writer.writeStr(entry['repo'] as string);
    writer.writeBin(incarnation);
  }
}

// ---------------------------------------------------------------------------
// CreateCursor (numeric round, v5 scope fence). The generated
// `DB_REQUEST_PAYLOAD_FIELDS['create_cursor']` table predates the mandatory
// member 4 `scopes` (`with = "scope_table_wire"`): an array of exact
// 2-tuples `[repo: str, incarnation: bin16]` (`wire/db_message.rs` 309-326,
// 497-600; `cursor_roots_tests.rs` 24-75). Member 0 `query_version`
// defaults to 0 when absent; members 1 `db`, 2 `query` (ReadQuery),
// 3 `page_size` and 4 `scopes` are required.
// ---------------------------------------------------------------------------

function readU32Member(reader: StrictReader, what: string): number {
  const value = reader.readU64();
  if (value > 0xffff_ffffn) decodeFail(`${what} exceeds u32`);
  return Number(value);
}

function writeU32Member(writer: WireWriter, raw: unknown, what: string): void {
  if (typeof raw === 'number') {
    if (!Number.isInteger(raw) || raw < 0 || raw > 0xffff_ffff) throw new TypeError(`${what} requires a u32 integer`);
    writer.writeUnsigned(BigInt(raw));
    return;
  }
  if (typeof raw === 'bigint') {
    if (raw < 0n || raw > 0xffff_ffffn) throw new TypeError(`${what} requires a u32 integer`);
    writer.writeUnsigned(raw);
    return;
  }
  throw new TypeError(`${what} requires a u32 integer`);
}

function readCreateCursor(reader: StrictReader): Record<string, unknown> {
  const count = reader.readStructHeader();
  const seen = new Set<number>();
  const members = new Map<number, unknown>();
  for (let i = 0; i < count; i += 1) {
    const key = reader.readIdentifier('create_cursor member key');
    const index = typeof key === 'bigint' ? Number(key) : key;
    if (typeof index !== 'number' || !Number.isInteger(index) || index < 0) {
      decodeFail('create_cursor member key must use an unsigned MessagePack integer');
    }
    if (seen.has(index)) decodeFail(`duplicate create_cursor member index ${index}`);
    seen.add(index);
    if (index === 0) {
      members.set(0, readU32Member(reader, 'create_cursor query_version'));
    } else if (index === 1) {
      members.set(1, reader.readStr());
    } else if (index === 2) {
      members.set(2, SLICE_CODEC.read(reader, 'ReadQuery', DEPTH_BUDGET));
    } else if (index === 3) {
      members.set(3, readU32Member(reader, 'create_cursor page_size'));
    } else if (index === 4) {
      const length = reader.readArrayHeader();
      const scopes: ScopeTableValue[] = [];
      for (let s = 0; s < length; s += 1) scopes.push(readScopeTable(reader));
      members.set(4, scopes);
    } else {
      reader.skipValue(undefined, 'create_cursor member');
    }
  }
  const out: Record<string, unknown> = { query_version: members.has(0) ? members.get(0) : 0 };
  const db = members.get(1);
  if (db === undefined) decodeFail('missing create_cursor member "db" at index 1');
  out['db'] = db;
  const query = members.get(2);
  if (query === undefined) decodeFail('missing create_cursor member "query" at index 2');
  out['query'] = query;
  const pageSize = members.get(3);
  if (pageSize === undefined) decodeFail('missing create_cursor member "page_size" at index 3');
  out['page_size'] = pageSize;
  const scopes = members.get(4);
  if (scopes === undefined) decodeFail('missing create_cursor member "scopes" at index 4');
  out['scopes'] = scopes;
  return out;
}

function writeCreateCursor(writer: WireWriter, value: unknown): void {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new TypeError('create_cursor requires an object named-form value');
  }
  const record = value as Record<string, unknown>;
  for (const wire of Object.keys(record)) {
    if (wire !== 'query_version' && wire !== 'db' && wire !== 'query' && wire !== 'page_size' && wire !== 'scopes') {
      shapeFail(`named-form value has undeclared struct field "${wire}"`);
    }
  }
  if (typeof record['db'] !== 'string') throw new TypeError('create_cursor member "db" requires a string');
  const query = record['query'];
  if (typeof query !== 'object' || query === null || Array.isArray(query)) {
    throw new TypeError('create_cursor member "query" requires a ReadQuery object');
  }
  const scopes = record['scopes'];
  if (!Array.isArray(scopes)) {
    throw new TypeError('create_cursor member "scopes" requires an array of scope entries');
  }
  writer.writeMapHeader(5);
  writer.writeUnsigned(0);
  writeU32Member(writer, record['query_version'] ?? 0, 'create_cursor member "query_version"');
  writer.writeUnsigned(1);
  writer.writeStr(record['db'] as string);
  writer.writeUnsigned(2);
  SLICE_CODEC.write(writer, 'ReadQuery', query, REQUEST_DEPTH_BUDGET);
  writer.writeUnsigned(3);
  writeU32Member(writer, record['page_size'], 'create_cursor member "page_size"');
  writer.writeUnsigned(4);
  writer.writeArrayHeader(scopes.length);
  for (const scope of scopes) {
    if (typeof scope !== 'object' || scope === null || Array.isArray(scope)) {
      throw new TypeError('scope entry requires a { repo, incarnation } object');
    }
    const entry = scope as Record<string, unknown>;
    if (typeof entry['repo'] !== 'string') throw new TypeError('scope entry "repo" requires a string');
    const incarnation = entry['incarnation'];
    if (!(incarnation instanceof Uint8Array) || incarnation.length !== 16) {
      throw new TypeError('scope entry "incarnation" requires a 16-byte Uint8Array');
    }
    writer.writeArrayHeader(2);
    writer.writeStr(entry['repo'] as string);
    writer.writeBin(incarnation);
  }
}

const TABLE: RootVariantTable = DB_REQUEST_IDS as unknown as RootVariantTable;
const PAYLOAD_TABLES: RootPayloadFieldTables = DB_REQUEST_PAYLOAD_FIELDS as unknown as RootPayloadFieldTables;
// Round C4d: the seeded NEWTYPE-over-slice-enum payload variants (the
// payload IS the enum value; see `payloadEnumReadersFromTables`).
const PAYLOAD_ENUM_TABLES = DB_REQUEST_PAYLOAD_ENUMS as unknown as Readonly<Record<string, string>>;

const DEPTH_BUDGET = SLICE_DEPTH_BUDGET;
const PAYLOAD_READERS: RootPayloadReaders = {
  ...payloadReadersFromTables(PAYLOAD_TABLES, SLICE_CODEC, DEPTH_BUDGET),
  ...payloadEnumReadersFromTables(PAYLOAD_ENUM_TABLES, SLICE_CODEC, DEPTH_BUDGET),
  // Numeric round: `get_record` gains the mandatory scope fence (member 4).
  'get_record': (reader: StrictReader) => readGetRecord(reader),
  'create_cursor': (reader: StrictReader) => readCreateCursor(reader),
};
const PAYLOAD_ENCODERS: RootPayloadEncoders = {
  ...payloadEncodersFromTables(PAYLOAD_TABLES, SLICE_CODEC, REQUEST_DEPTH_BUDGET),
  ...payloadEnumEncodersFromTables(PAYLOAD_ENUM_TABLES, SLICE_CODEC, REQUEST_DEPTH_BUDGET),
  'get_record': (writer: WireWriter, value: Record<string, unknown>) => writeGetRecord(writer, value),
  'create_cursor': (writer: WireWriter, value: Record<string, unknown>) => writeCreateCursor(writer, value),
};

export type DbRequestValue = { readonly op: string } & Readonly<Record<string, unknown>>;

export function encodeDbRequest(value: DbRequestValue): Uint8Array {
  return encodeRootValue('DbRequest', TABLE, PAYLOAD_ENCODERS, 'op', value);
}

export function decodeDbRequest(bytes: Uint8Array): DbRequestValue {
  return decodeRootValue('DbRequest', TABLE, PAYLOAD_READERS, 'op', bytes) as DbRequestValue;
}
