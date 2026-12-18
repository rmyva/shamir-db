/**
 * The `QueryRecord` adapter (round C4k; the typed reply family joins in the
 * wn8 merge): the hand-written read-result record terminal
 * (`src/read/core/query_record.rs`). Serialize is a pure passthrough —
 * `Direct` -> `QueryValue::serialize`, `Inserted` -> `InsertedRecord::serialize`,
 * `IdBytes` -> the msgpack `bin` frame — and deserialize routes
 * `deserialize_any` bytes: a `bin` frame is `IdBytes` and every OTHER
 * self-describing value is `Direct(QueryValue)`. Consequence:
 * `Direct(QueryValue::Bin)` encodes as `bin` but the same bytes decode to
 * `IdBytes` (encode-only slot); numeric and named bytes are byte-identical
 * for every slot.
 *
 * Round wn8 + the 0/1/2/4/8 family (task #454, `typed_reply_record` + the
 * `QueryRecordMapKey` visitor): in wire mode a map whose FIRST key is an
 * UNSIGNED identifier is the typed reply record slot `{reply_type_id:
 * payload}` (`TypedReplyDto::deserialize`), NOT a `Direct(QueryValue)` map:
 * - id 3 (the reserved seed-repository status) and every other unsigned id
 *   are `invalid-identifier` (`ReplyTypeIdVisitor::visit_id`);
 * - ids 0/1/2 (the export receipts, `export-receipt-reply.ts`), 4 (the
 *   changes-since response, `changes-since-reply.ts`) and 8 (the real
 *   replication status, `seed-status-reply.ts`) carry their family codecs
 *   beside the ids 5/6/7 schema-migration apply/plan/status results —
 *   every payload decoded member-by-member per the numeric goldens
 *   (`query_record_unit_tests.rs`, `seed_status_tests.rs`, the shared
 *   `queryrecord-typed-*` / `typed-reply-seed-status-*` vector rows);
 *   a scalar payload at any struct family site (e.g. `{4: nil}`) is the
 *   `decode` class, never an unknown identifier;
 * - a second envelope entry is `multiple-entries`.
 *
 * Exact golden literals (`converted/read_side/core/query_record_tests.rs`):
 * - `Direct(Int(7))` = `0x07`, `Null` = `0xc0`, `Str("x")` = `a1 "x"`,
 *   `F64(2.0)` = `cb` + 8 bytes, `List([Null])` = `91 c0`,
 *   `Map({"a": 1})` = `81 a1 "a" 01` (six round-trip slots);
 * - `Direct(Bin([1, 2]))` = `c4 02 01 02` encode-only; the same bytes
 *   decode to `IdBytes([1, 2])` (bin routing test).
 * Big, Dec and Set stay unpinned (no sourced golden exists for their
 * encoder output, query_record_tests.rs header) — enumerated, not silently
 * skipped. The `record` ROOT variant is OUT of THIS adapter's scope: it
 * rides the root DbResponse codec (cursor_roots_tests.rs RECORD_NUMERIC =
 * `81 1b 81 00 07` pins its exact bytes), not the QueryRecord terminal.
 *
 * Named-form TS value: the `QueryValue` tree of `../c4j/query-value.js` for
 * `Direct`/`Inserted` (the `InsertedRecord` top-level sort is the encoder
 * site's own rule and is NOT applied here), a raw `Uint8Array` for
 * `IdBytes`, or `{ typedReply: <id>, ...members }` for the typed reply
 * slots (checksum members as `Uint8Array`, enums as their wire names,
 * skipped members as `null` / absent; the ID 8 rows carry the `rowKind`
 * discriminator of `seed-status-reply.ts`).
 */

import { WireStrictError } from '../../../primitives/errors.js';
import { MAX_SKIP_DEPTH } from '../../../primitives/reader.js';
import type { StrictReader, WireValue } from '../../../primitives/reader.js';
import type { WireWriter } from '../../../primitives/writer.js';
import type { WireDictAdapter } from '../../adapter.js';
import { readQueryValueTree, writeQueryValueTree } from '../c4j/query-value.js';
import {
  decodeError, invalidIdentifier, readFieldMap, writeFieldMap, readUnsignedId,
  isUnsignedMarker, isSignedMarker, isArrayMarker, type ReplyField,
} from './typed-reply-shared.js';
import { readExportReply, writeExportReply } from './export-receipt-reply.js';
import { readChangesSinceReply, writeChangesSinceReply } from './changes-since-reply.js';
import { readSeedStatusReply, writeSeedStatusReply } from './seed-status-reply.js';

const APPLY_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'protocol_version', kind: 'u16', req: true },
  { index: 1, wire: 'migration_id', kind: 'string', req: true },
  { index: 2, wire: 'ordinal', kind: 'u64', req: true },
  { index: 3, wire: 'checksum', kind: 'checksum', req: true },
  { index: 4, wire: 'status', kind: 'string', req: true },
  { index: 5, wire: 'applied_at_unix_micros', kind: 'u64', req: false },
  { index: 6, wire: 'fence_generation', kind: 'u64', req: false },
  { index: 7, wire: 'error', kind: 'unsupportedOption', req: false },
];

const METADATA_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'id', kind: 'string', req: true },
  { index: 1, wire: 'ordinal', kind: 'u64', req: true },
  { index: 2, wire: 'display_name', kind: 'string', req: true },
  { index: 3, wire: 'canonical_version', kind: 'u16', req: true },
];

const PREDECESSOR_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'migration_id', kind: 'string', req: false },
  { index: 1, wire: 'ordinal', kind: 'u64', req: true },
  { index: 2, wire: 'checksum', kind: 'checksum', req: true },
];

const PLANNED_OPERATION_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'operation_index', kind: 'u32', req: true },
  { index: 1, wire: 'operation_kind', kind: 'string', req: true },
  { index: 2, wire: 'target', kind: 'string', req: true },
  { index: 3, wire: 'work_bound', kind: 'u64', req: false },
  { index: 4, wire: 'dependent_functions', kind: 'strVec', req: true, skipEmpty: true },
  { index: 5, wire: 'affected_database_registrations', kind: 'strVec', req: true, skipEmpty: true },
];

const PLAN_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'protocol_version', kind: 'u16', req: true },
  { index: 1, wire: 'migration', kind: { struct: METADATA_FIELDS }, req: true },
  { index: 2, wire: 'checksum', kind: 'checksum', req: true },
  { index: 3, wire: 'predecessor', kind: { struct: PREDECESSOR_FIELDS }, req: true },
  // No skip attribute: the golden writes the empty array (`04 90`).
  { index: 4, wire: 'operations', kind: { vec: PLANNED_OPERATION_FIELDS }, req: true },
  { index: 5, wire: 'total_work_bound', kind: 'u64', req: false },
  { index: 6, wire: 'warnings', kind: 'warningVec', req: true, skipEmpty: true },
  { index: 7, wire: 'recovery_summary', kind: 'string', req: false },
  { index: 8, wire: 'requires_server_wide_fence', kind: 'bool', req: false },
];

const TARGET_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'database_identity', kind: 'base58', req: true },
];

const IN_FLIGHT_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'migration_id', kind: 'string', req: true },
  { index: 1, wire: 'ordinal', kind: 'u64', req: true },
  { index: 2, wire: 'operation_index', kind: 'u32', req: false },
  { index: 3, wire: 'fence_generation', kind: 'u64', req: true },
  { index: 4, wire: 'status', kind: 'string', req: true },
  { index: 5, wire: 'in_doubt_reason', kind: 'string', req: false },
];

const APPLIED_ENTRY_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'id', kind: 'string', req: true },
  { index: 1, wire: 'ordinal', kind: 'u64', req: true },
  { index: 2, wire: 'checksum', kind: 'checksum', req: true },
];

// STATUS keys are the declaration indices of `SchemaMigrationStatusResult`
// (reply_family_drift_tests.rs STATUS_NUMERIC): the golden writes keys
// {0,1,3,5,8} — the skipped options 2/4/6/7 and the empty `applied` list
// leave holes; key 5 carries the bare `checksum_validation` enum id.
const STATUS_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'protocol_version', kind: 'u16', req: true },
  { index: 1, wire: 'target', kind: { struct: TARGET_FIELDS }, req: true },
  { index: 2, wire: 'last_applied_id', kind: 'string', req: false },
  { index: 3, wire: 'last_applied_ordinal', kind: 'u64', req: true },
  { index: 4, wire: 'last_applied_checksum', kind: 'checksum', req: false },
  { index: 5, wire: 'checksum_validation', kind: 'enumChecksumValidation', req: true },
  { index: 6, wire: 'in_flight', kind: { struct: IN_FLIGHT_FIELDS }, req: false },
  { index: 7, wire: 'error', kind: 'unsupportedOption', req: false },
  { index: 8, wire: 'fence_generation', kind: 'u64', req: true },
  // `skip_serializing_if = Vec::is_empty`: absent decodes as the empty vec.
  { index: 9, wire: 'applied', kind: { vec: APPLIED_ENTRY_FIELDS }, req: true, skipEmpty: true },
];


// ── reply ids 13 / 18 / 25 (`schema_receipt.rs` numeric structs) ────────────

const SCHEMA_INDEX_ENTRY_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'name', kind: 'string', req: true },
  { index: 1, wire: 'unique', kind: 'bool', req: true },
  // skip_serializing_if Option::is_none: absent decodes `null`, written omitted.
  { index: 2, wire: 'kind', kind: 'optStrSkip', req: false },
];

const LIST_INDEXES_FIELDS: readonly ReplyField[] = [
  // `deserialize_list_indexes_target`: the u8 member must be exactly 3.
  { index: 0, wire: 'target', kind: 'u16', req: true },
  { index: 1, wire: 'indexes', kind: { vec: SCHEMA_INDEX_ENTRY_FIELDS }, req: true },
];

const SCHEMA_GET_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'table', kind: 'string', req: true },
  { index: 1, wire: 'repo', kind: 'string', req: true },
  { index: 2, wire: 'schema', kind: 'fieldRuleVec', req: true },
  { index: 3, wire: 'schema_version', kind: 'u64', req: true },
];

const SCHEMA_MUTATION_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'table', kind: 'optStrSkip', req: false },
  { index: 1, wire: 'repo', kind: 'optStrSkip', req: false },
  { index: 2, wire: 'ok', kind: 'optBoolSkip', req: false },
  { index: 3, wire: 'schema_version', kind: 'u64', req: true },
  { index: 4, wire: 'removed', kind: 'optBoolSkip', req: false },
];

const VALIDATOR_BINDING_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'validator_id', kind: 'string', req: true },
  { index: 1, wire: 'priority', kind: 'u16', req: true },
];

const DESCRIBE_TABLE_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'table', kind: 'string', req: true },
  { index: 1, wire: 'repo', kind: 'string', req: true },
  { index: 2, wire: 'schema', kind: 'fieldRuleVec', req: true },
  { index: 3, wire: 'schema_version', kind: 'u64', req: true },
  { index: 4, wire: 'indexes', kind: { vec: SCHEMA_INDEX_ENTRY_FIELDS }, req: true },
  { index: 5, wire: 'validators', kind: { vec: VALIDATOR_BINDING_FIELDS }, req: true },
  { index: 6, wire: 'retention', kind: 'optNilOnly', req: false },
  { index: 7, wire: 'buffer', kind: 'optNilOnly', req: false },
  { index: 8, wire: 'owner', kind: 'optStrSkip', req: false },
  { index: 9, wire: 'group', kind: 'optStrSkip', req: false },
  { index: 10, wire: 'mode', kind: 'optU32Skip', req: false },
];

/** The numeric reply ids of `ReplyTypeId` (typed_reply_id_decode.rs):
 * 0/1/2 export receipts, 3 reserved, 4 changes-since, 5/6/7 schema-migration
 * results, 8 seed-repository status, 13 list-indexes, 18 schema-receipt,
 * 25 describe-table. */
export const TYPED_REPLY_IDS: readonly number[] = [0, 1, 2, 4, 5, 6, 7, 8, 13, 18, 25];

function isTypedReplyId(id: number): boolean {
  return TYPED_REPLY_IDS.includes(id);
}

/** The tag-18 payload: `{schemaTag: 55|52|53|54, ...payload members}`. The
 * committed Get accept row (`typed-reply-schema-get-receipt`) carries the
 * legacy layout `{0: 1, 55: receipt}` while the Mutation rows and the
 * current Rust serializer (`schema_receipt.rs` SchemaReceiptDto::serialize)
 * use `{0: tag, 1: payload}` — both layouts decode, and the re-encode keeps
 * the layout it decoded. */
const SCHEMA_TAG_GET = 55;
const SCHEMA_TAG_LEGACY_GET = 1;
const LEGACY_GET_PAYLOAD_MEMBER = 55;

function readSchemaReceipt(reader: StrictReader, depth: number): Record<string, unknown> {
  const count = reader.readStructHeader();
  if (count !== 2) {
    throw decodeError(`schema receipt must hold exactly members 0 and 1, got ${count}`);
  }
  let tag: number | bigint;
  try {
    tag = reader.readIdentifier('schema receipt operation tag');
  } catch (error) {
    // The JSON pins the payload-key rejection of the tag-18 map as the
    // `decode` class (the shared row `typed-reply-schema-named-ddl-refused`).
    if (error instanceof WireStrictError && error.kind === 'invalid-identifier') {
      throw decodeError('schema receipt operation tag must be an unsigned integer');
    }
    throw error;
  }
  if (typeof tag !== 'number' || !Number.isSafeInteger(tag)) {
    throw decodeError('schema receipt operation tag must be an unsigned integer');
  }
  if (tag !== SCHEMA_TAG_GET && !(tag >= 52 && tag <= 54) && tag !== SCHEMA_TAG_LEGACY_GET) {
    throw decodeError(`unknown schema operation tag ${tag}`);
  }
  const legacy = tag === SCHEMA_TAG_LEGACY_GET;
  if (legacy) {
    // Legacy layout: the payload rides member 55, not member 1.
    const payloadMember = reader.readIdentifier('schema receipt payload member');
    if (payloadMember !== LEGACY_GET_PAYLOAD_MEMBER) {
      throw decodeError(`legacy schema receipt payload must ride member ${LEGACY_GET_PAYLOAD_MEMBER}`);
    }
    const payload = readFieldMap(reader, SCHEMA_GET_FIELDS, 'schema receipt', depth);
    return { schemaTag: tag, ...payload };
  }
  const fields = tag === SCHEMA_TAG_GET ? SCHEMA_GET_FIELDS : SCHEMA_MUTATION_FIELDS;
  const payload = readFieldMap(reader, fields, 'schema receipt', depth);
  return { schemaTag: tag, ...payload };
}

function writeSchemaReceipt(writer: WireWriter, value: Record<string, unknown>, depth: number): void {
  const tag = value['schemaTag'];
  if (typeof tag !== 'number' || (tag !== SCHEMA_TAG_GET && !(tag >= 52 && tag <= 54) && tag !== SCHEMA_TAG_LEGACY_GET)) {
    throw new TypeError('schema receipt requires schemaTag 55, 1 (legacy Get) or 52..54');
  }
  if (tag === SCHEMA_TAG_LEGACY_GET) {
    writer.writeMapHeader(2);
    writer.writeUnsigned(tag);
    writer.writeUnsigned(LEGACY_GET_PAYLOAD_MEMBER);
    writeFieldMap(writer, SCHEMA_GET_FIELDS, value, depth);
    return;
  }
  const fields = tag === SCHEMA_TAG_GET ? SCHEMA_GET_FIELDS : SCHEMA_MUTATION_FIELDS;
  writer.writeMapHeader(2);
  writer.writeUnsigned(tag);
  writeFieldMap(writer, fields, value, depth);
}

function readListIndexesReceipt(reader: StrictReader, depth: number): Record<string, unknown> {
  const payload = readFieldMap(reader, LIST_INDEXES_FIELDS, 'list indexes receipt', depth);
  if (payload['target'] !== 3) {
    throw decodeError(`LIST INDEXES target must be 3, got ${String(payload['target'])}`);
  }
  return payload;
}

function writeListIndexesReceipt(writer: WireWriter, value: Record<string, unknown>, depth: number): void {
  if (value['target'] !== 3) {
    throw new TypeError('LIST INDEXES target must be 3');
  }
  writeFieldMap(writer, LIST_INDEXES_FIELDS, value, depth);
}

const TYPED_REPLY_FIELDS: Readonly<Record<number, readonly ReplyField[]>> = {
  5: APPLY_FIELDS,
  6: PLAN_FIELDS,
  7: STATUS_FIELDS,
};

const UTF8 = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });

/** The direct record map (string / UTF-8 bin keys -> `Direct(QueryValue)`):
 * the `readQueryValueTree` map-entry loop, mirrored verbatim because the map
 * header was already consumed for the typed-slot classification above. */
function readDirectRecordEntries(reader: StrictReader, count: number, depth: number): WireValue {
  const positions = new Map<string, number>();
  const entries: { key: string; value: WireValue }[] = [];
  for (let i = 0; i < count; i += 1) {
    const keyMarker = reader.peekByte();
    if (keyMarker === undefined) {
      throw decodeError('MessagePack input ended early');
    }
    let key: string;
    if (keyMarker === 0xc4 || keyMarker === 0xc5 || keyMarker === 0xc6) {
      // D1 decoder parity: a bin map KEY whose bytes are valid UTF-8 becomes
      // the plain string key; invalid UTF-8 in such a key is REJECTED.
      const bin = reader.readBin();
      try {
        key = UTF8.decode(bin);
      } catch {
        throw decodeError('invalid UTF-8 in a bin map key is not a QueryValue map key');
      }
    } else {
      const read = reader.readKey();
      if (typeof read !== 'string') {
        throw decodeError('an integer map key is not a QueryValue map key');
      }
      key = read;
    }
    const value = readQueryValueTree(reader, depth - 1);
    const existing = positions.get(key);
    if (existing !== undefined) {
      throw decodeError(`duplicate map key: "${key}"`);
    }
    positions.set(key, entries.length);
    entries.push({ key, value });
  }
  return { entries };
}

/** The typed reply slot: `{reply_type_id: payload}`. */
function readTypedReply(reader: StrictReader, id: number | bigint, depth: number): Record<string, unknown> {
  if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0 || !isTypedReplyId(id)) {
    throw invalidIdentifier('no typed reply owns this reply_type_id');
  }
  switch (id) {
    case 0: case 1: case 2:
      return readExportReply(reader, id, depth);
    case 4:
      return readChangesSinceReply(reader, depth);
    case 8:
      return readSeedStatusReply(reader, depth);
    case 13:
      return readListIndexesReceipt(reader, depth);
    case 18:
      return readSchemaReceipt(reader, depth);
    case 25:
      return readFieldMap(reader, DESCRIBE_TABLE_FIELDS, 'describe table receipt', depth);
    default: {
      const fields = TYPED_REPLY_FIELDS[id];
      if (fields === undefined) {
        throw decodeError(`typed reply id ${id} has no TypeScript payload reader (migration consumer lane)`);
      }
      const payload = readFieldMap(reader, fields, `typed reply ${id}`, depth - 1);
      return { typedReply: id, ...payload };
    }
  }
}

function writeTypedReply(writer: WireWriter, value: Record<string, unknown>, depth: number): void {
  const id = value['typedReply'];
  if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0 || !isTypedReplyId(id)) {
    throw new TypeError(`QueryRecord typed reply value carries no implemented reply id`);
  }
  const payload: Record<string, unknown> = { ...value };
  delete payload['typedReply'];
  writer.writeMapHeader(1);
  writer.writeUnsigned(id);
  switch (id) {
    case 0: case 1: case 2:
      writeExportReply(writer, id, payload, depth);
      return;
    case 4:
      writeChangesSinceReply(writer, payload, depth);
      return;
    case 8:
      writeSeedStatusReply(writer, payload, depth);
      return;
    case 13:
      writeListIndexesReceipt(writer, payload, depth);
      return;
    case 18:
      writeSchemaReceipt(writer, payload, depth);
      return;
    case 25:
      writeFieldMap(writer, DESCRIBE_TABLE_FIELDS, payload, depth);
      return;
    default: {
      const fields = TYPED_REPLY_FIELDS[id];
      if (fields === undefined) {
        throw new TypeError(`QueryRecord typed reply value carries no implemented reply id`);
      }
      writeFieldMap(writer, fields, payload, depth - 1);
    }
  }
}

export const QUERY_RECORD_ADAPTER: WireDictAdapter = {
  typeName: 'QueryRecord',

  read(reader: StrictReader, budget: number): WireValue | Uint8Array | Record<string, unknown> {
    const marker = reader.peekByte();
    if (marker === undefined) {
      throw new WireStrictError('decode', 'QueryRecord: MessagePack input ended early');
    }
    // deserialize_any routes a bin frame to `IdBytes` (query_record.rs
    // 87-93); every other marker goes to the QueryValue visitor.
    if (marker === 0xc4 || marker === 0xc5 || marker === 0xc6) {
      return reader.readBin();
    }
    if (budget <= 0) {
      throw new WireStrictError('decode', 'QueryRecord: nested slice depth budget exceeded');
    }
    // The wire-mode record slot (`QueryRecordMapKey`): a map whose FIRST key
    // is an UNSIGNED identifier is the typed reply envelope, never a
    // `Direct(QueryValue)` map. The header is consumed here either way, so
    // the string-key case drives the `readQueryValueTree` entry loop below
    // (mirrored verbatim, header already consumed).
    if ((marker >= 0x80 && marker <= 0x8f) || marker === 0xde || marker === 0xdf) {
      const count = reader.readMapHeader();
      const keyMarker = reader.peekByte();
      if (count === 0) {
        return { entries: [] };
      }
      if (keyMarker === undefined) {
        throw new WireStrictError('decode', 'QueryRecord: MessagePack input ended early');
      }
      if (isUnsignedMarker(keyMarker)) {
        const id = readUnsignedId(reader, 'QueryRecord reply_type_id');
        const value = readTypedReply(reader, id, budget);
        if (count > 1) {
          // Rust `TypedReplyDtoVisitor`: a second envelope entry is
          // EXTERNAL_ENUM_MULTIPLE_ENTRIES (parsed before raising).
          for (let i = 1; i < count; i += 1) {
            reader.skipValue(MAX_SKIP_DEPTH, 'QueryRecord typed reply envelope');
            reader.skipValue(MAX_SKIP_DEPTH, 'QueryRecord typed reply envelope');
          }
          throw new WireStrictError('multiple-entries', 'QueryRecord: typed reply envelope must contain exactly one entry');
        }
        return value;
      }
      if (isSignedMarker(keyMarker)) {
        // `QueryRecordMapKeyVisitor::visit_i*` — EXTERNAL_ENUM_INVALID_IDENTIFIER.
        throw invalidIdentifier('a signed integer is not a record map key');
      }
      const keyIsText = (keyMarker >= 0xa0 && keyMarker <= 0xbf) || keyMarker === 0xd9
        || keyMarker === 0xda || keyMarker === 0xdb;
      const keyIsBin = keyMarker === 0xc4 || keyMarker === 0xc5 || keyMarker === 0xc6;
      if (keyIsText || keyIsBin) {
        return readDirectRecordEntries(reader, count, budget);
      }
      if (isArrayMarker(keyMarker) || keyMarker === 0xc7 || keyMarker === 0xc8 || keyMarker === 0xc9) {
        throw new WireStrictError('decode', 'QueryRecord: container map key is not a record');
      }
      // nil / bool / float at the map-key site (visit_unit / visit_bool /
      // visit_f* of `QueryRecordMapKeyVisitor`).
      throw new WireStrictError('invalid-shape', 'QueryRecord: map key is not a string data key or unsigned reply identifier');
    }
    const value = readQueryValueTree(reader, budget);
    // QueryRecord's visit_f64 explicitly refuses non-finite top-level floats
    // (query_record.rs:117-120). QueryValue nested inside containers keeps its
    // own serde visitor semantics; only this deserialize_any root value is gated.
    if (typeof value === 'object' && value !== null && 'f64' in value
      && typeof value.f64 === 'number' && !Number.isFinite(value.f64)) {
      throw new WireStrictError('decode', 'non-finite float in QueryRecord');
    }
    return value;
  },

  write(writer: WireWriter, value: unknown, budget: number): void {
    if (value instanceof Uint8Array) {
      // `IdBytes`: serialize_bytes (query_record.rs 63-65); the canonical
      // bin form of `writer.writeValue`.
      writer.writeValue(value);
      return;
    }
    if (budget <= 0) {
      throw new WireStrictError('decode', 'QueryRecord: nested slice depth budget exceeded');
    }
    if (typeof value === 'object' && value !== null && 'typedReply' in (value as Record<string, unknown>)) {
      writeTypedReply(writer, value as Record<string, unknown>, budget);
      return;
    }
    writeQueryValueTree(writer, value, budget);
  },
};
