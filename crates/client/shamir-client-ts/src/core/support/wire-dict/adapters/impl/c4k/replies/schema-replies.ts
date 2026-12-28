/**
 * Replies 13 (LIST INDEXES), 18 (schema receipt) and 25 (DESCRIBE TABLE),
 * `read/receipts/base/schema_receipt.rs`.
 */

import { WireStrictError } from '../../../../primitives/errors.js';
import type { StrictReader } from '../../../../primitives/reader.js';
import type { WireWriter } from '../../../../primitives/writer.js';
import { decodeError, readFieldMap, writeFieldMap, type ReplyField } from '../typed-reply-shared.js';
import { BUFFER_CONFIG_FIELDS } from '../export-receipt-reply.js';

/** `Retention`: every member is a skipped `Option<u64>`. */
const RETENTION_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'max_age_secs', kind: 'optU64Big', req: false },
  { index: 1, wire: 'max_count', kind: 'optU64Big', req: false },
  { index: 2, wire: 'min_count', kind: 'optU64Big', req: false },
];

// ── reply ids 13 / 18 / 25 (`schema_receipt.rs` numeric structs) ────────────

const SCHEMA_INDEX_ENTRY_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'name', kind: 'string', req: true },
  { index: 1, wire: 'unique', kind: 'bool', req: true },
  { index: 2, wire: 'kind', kind: 'doubleStr', req: false },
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

export const DESCRIBE_TABLE_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'table', kind: 'string', req: true },
  { index: 1, wire: 'repo', kind: 'string', req: true },
  { index: 2, wire: 'schema', kind: 'fieldRuleVec', req: true },
  { index: 3, wire: 'schema_version', kind: 'u64', req: true },
  { index: 4, wire: 'indexes', kind: { vec: SCHEMA_INDEX_ENTRY_FIELDS }, req: true },
  { index: 5, wire: 'validators', kind: { vec: VALIDATOR_BINDING_FIELDS }, req: true },
  { index: 6, wire: 'retention', kind: { doubleStruct: RETENTION_FIELDS }, req: false },
  { index: 7, wire: 'buffer', kind: { doubleStruct: BUFFER_CONFIG_FIELDS }, req: false },
  { index: 8, wire: 'owner', kind: 'doubleStr', req: false },
  { index: 9, wire: 'group', kind: 'doubleStr', req: false },
  { index: 10, wire: 'mode', kind: 'doubleU32', req: false },
];

// ── reply 18: `{0: operation tag, 1: payload}` ──────────────────────────────

/** `BatchOp` tag of GetTableSchema; 52..54 are set / add / remove rule. */
const SCHEMA_TAG_GET = 55;

function isSchemaTag(tag: number): boolean {
  return tag === SCHEMA_TAG_GET || (tag >= 52 && tag <= 54);
}

/** One member key or tag: an unsigned integer, else the `decode` class. */
function readReceiptUnsigned(reader: StrictReader, what: string): number {
  let value: number | bigint;
  try {
    value = reader.readIdentifier(what);
  } catch (error) {
    if (error instanceof WireStrictError && error.kind === 'invalid-identifier') {
      throw decodeError(`${what} must be an unsigned integer`);
    }
    throw error;
  }
  if (typeof value !== 'number') throw decodeError(`${what} is out of range`);
  return value;
}

export function readSchemaReceipt(reader: StrictReader, depth: number): Record<string, unknown> {
  let count: number;
  try {
    count = reader.readStructHeader();
  } catch (error) {
    if (error instanceof WireStrictError && (error.kind === 'invalid-shape' || error.kind === 'positional-struct')) {
      throw decodeError('schema receipt must be a keyed map');
    }
    throw error;
  }
  // Lane #2618(b): a success reply may gain optional members within one
  // query-version major — an unknown member id is SKIPPED (every value
  // nested inside it with it); a duplicated id, known or unknown, stays
  // the `decode` refusal (readFieldMap semantics). The tag-before-payload
  // order and the known tag set stay strict.
  const unknownSeen = new Set<number>();
  let tag: number | undefined;
  let payload: Record<string, unknown> | undefined;
  for (let entry = 0; entry < count; entry += 1) {
    const key = readReceiptUnsigned(reader, 'schema receipt member');
    if (key > 0xff) {
      // The Rust visitor keys are `UnsignedU8`: an out-of-u8 member id is
      // the `decode` refusal, never a skippable unknown member.
      throw decodeError(`schema receipt member id ${key} is out of u8 range`);
    }
    if (key === 0) {
      if (tag !== undefined) throw decodeError('schema receipt duplicate member 0');
      tag = readReceiptUnsigned(reader, 'schema receipt operation tag');
      if (!isSchemaTag(tag)) throw decodeError(`unknown schema operation tag ${tag}`);
    } else if (key === 1) {
      if (payload !== undefined) throw decodeError('schema receipt duplicate member 1');
      if (tag === undefined) throw decodeError('schema receipt operation tag must precede the payload');
      const fields = tag === SCHEMA_TAG_GET ? SCHEMA_GET_FIELDS : SCHEMA_MUTATION_FIELDS;
      // The payload map is a container OF the receipt: it is charged its own
      // depth slot for the KNOWN members, while the unknown-member skip
      // beside it runs under the TOTAL physical ledger (lane #2618 round 2).
      payload = readFieldMap(reader, fields, 'schema receipt', depth - 1);
    } else {
      if (unknownSeen.has(key)) throw decodeError(`schema receipt duplicate member ${key}`);
      unknownSeen.add(key);
      reader.skipUnknownValue('schema receipt');
    }
  }
  if (tag === undefined || payload === undefined) throw decodeError('schema receipt incomplete');
  return { schemaTag: tag, ...payload };
}

export function writeSchemaReceipt(writer: WireWriter, value: Record<string, unknown>, depth: number): void {
  const tag = value['schemaTag'];
  if (typeof tag !== 'number' || !isSchemaTag(tag)) {
    throw new TypeError('schema receipt requires schemaTag 55 or 52..54');
  }
  writer.writeMapHeader(2);
  writer.writeUnsigned(0);
  writer.writeUnsigned(tag);
  writer.writeUnsigned(1);
  writeFieldMap(writer, tag === SCHEMA_TAG_GET ? SCHEMA_GET_FIELDS : SCHEMA_MUTATION_FIELDS, value, depth);
}

// ── reply 13 ────────────────────────────────────────────────────────────────

export function readListIndexesReceipt(reader: StrictReader, depth: number): Record<string, unknown> {
  const payload = readFieldMap(reader, LIST_INDEXES_FIELDS, 'list indexes receipt', depth);
  if (payload['target'] !== 3) {
    throw decodeError(`LIST INDEXES target must be 3, got ${String(payload['target'])}`);
  }
  return payload;
}

export function writeListIndexesReceipt(writer: WireWriter, value: Record<string, unknown>, depth: number): void {
  if (value['target'] !== 3) {
    throw new TypeError('LIST INDEXES target must be 3');
  }
  writeFieldMap(writer, LIST_INDEXES_FIELDS, value, depth);
}
