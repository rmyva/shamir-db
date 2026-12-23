/**
 * The `BatchResponse` adapter (round C4l, task #2030): the shared payload of
 * the `DbResponse::Batch` / `DbResponse::TxBatch` root variants
 * (`crates/query/shamir-query-types/src/ops/batch/req/batch_response.rs`
 * lines 30-64), pinned by the converted oracle
 * `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/
 * roots_side/response_tests.rs` (`db_response_batch_and_tx_batch_have_exact_
 * numeric_and_named_bytes` lines 739-854 and the minimal/broken frames).
 *
 * Numeric wire rule — a member-id keyed map over the declaration order
 * `0=id, 1=results, 2=execution_plan, 3=edge_provenance,
 * 4=execution_time_us, 5=transaction, 6=interner_delta`:
 * - `id` (QueryValue), `execution_plan` (`Vec<Vec<String>>`) and
 *   `execution_time_us` (u64) carry NO serde default: a missing member is
 *   serde `missing_field` — the `decode` class (the BROKEN golden fails
 *   inside `results`, the holes-only MIN frame keeps 0, 1, 2, 4);
 * - `results` (`#[serde(default)]` TMap) is ALWAYS SERIALIZED (no skip
 *   attribute) and decodes an absent member as the empty map (MIN golden
 *   `01 80`);
 * - `edge_provenance` / `interner_delta` carry `default +
 *   skip_serializing_if = "TMap::is_empty"`: skipped when empty on encode,
 *   decoded as `{}` when absent;
 * - `transaction` carries `default + skip_serializing_if Option::is_none`:
 *   skipped when `None` on encode, an explicit nil decodes `null`;
 * - member maps are STRING-keyed MessagePack maps (`{"u": ...}`),
 *   `edge_provenance` nests one level (`{"o": {"u": EdgeKind}}`), and the
 *   `EdgeKind` unit enum rides the shared slice codec.
 *
 * Member routing: `id` → the `QueryValue` adapter (raw scalar `07` for
 * `Int(7)`), `results` values → slice `QueryResult`, `transaction` → the
 * `TransactionInfo` adapter, `interner_delta` values → slice
 * `InternerDelta` (its `entries` are the `u64-string` tuple pairs).
 *
 * Named-form TS value: `{ id, results, execution_plan, edge_provenance,
 * execution_time_us, transaction, interner_delta }` — absent defaults are
 * filled on decode (`results`/`edge_provenance`/`interner_delta` `{}`,
 * `execution_plan` `[]`, `transaction` `null`), `id`/`execution_time_us`
 * are required, and the encoder omits exactly the skip-predicate members.
 * Trailing bytes stay the caller's `reader.finish()` duty.
 */

import { WireStrictError } from '../../../primitives/errors.js';
import { normalizeInt } from '../../../root/common.js';
import { MAX_SKIP_DEPTH, type StrictReader } from '../../../primitives/reader.js';
import { type WireWriter } from '../../../primitives/writer.js';
import { sliceCodec } from '../../slice-codec.js';
import type { WireDictAdapter } from '../../adapter.js';
import { QUERY_VALUE_ADAPTER } from '../c4j/query-value.js';
import { readGrantResultSlot, encodeGrantResultSlot, isEmptyResultSlot, type CheckedGrant, type GrantExpectation } from '../c4k/subscription/grant-slot.js';

/**
 * Subscription-specific context hook (task #2030, lane 3): the request
 * description of WHICH result aliases carry typed subscription grants
 * at their value slot. Bound BEFORE the reply is decoded and cleared in
 * a `finally` by the demux; a designated alias decodes its value slot
 * through the strict grant union reader instead of the generic
 * `QueryResult` carrier, refusing lookalikes and mismatches. Empty by
 * default — the named-only profile never designates a slot.
 */
let batchGrantSlotExpectations: ReadonlyMap<string, GrantExpectation> = new Map();

/** Bind the immutable per-alias grant expectations for the next decode. */
export function bindBatchGrantSlots(expectations: ReadonlyMap<string, GrantExpectation>): void {
  batchGrantSlotExpectations = expectations;
}

/** Clear the bound grant expectations (the demux's `finally` duty). */
export function clearBatchGrantSlots(): void {
  batchGrantSlotExpectations = new Map();
}

/** Read access for tests and the demux (the currently bound set). */
export function boundBatchGrantSlots(): ReadonlyMap<string, GrantExpectation> {
  return batchGrantSlotExpectations;
}

/** The u64 member bound shared by `execution_time_us`. */
const U64_MAX = 0xffff_ffff_ffff_ffffn;

function decodeError(message: string): WireStrictError {
  return new WireStrictError('decode', `BatchResponse: ${message}`);
}

/** Remap a scalar-at-struct-site header error to the `decode` class. */
function readWireStructHeader(reader: StrictReader): number {
  try {
    return reader.readStructHeader();
  } catch (error) {
    if (error instanceof WireStrictError && error.kind === 'invalid-shape') {
      throw decodeError('wire struct must be a keyed map, not a scalar');
    }
    throw error;
  }
}

/** `Option::is_none` on the named-form side: absent and null are both None. */
function isNone(raw: unknown): boolean {
  return raw === null || raw === undefined;
}

function checkU64(raw: unknown, name: string): number | bigint {
  if (typeof raw === 'number') {
    if (!Number.isSafeInteger(raw) || raw < 0) {
      throw new TypeError(`BatchResponse ${name} requires a non-negative safe integer or bigint`);
    }
    return BigInt(raw);
  }
  if (typeof raw === 'bigint') {
    if (raw < 0n || raw > U64_MAX) {
      throw new TypeError(`BatchResponse ${name} must fit an unsigned 64-bit integer`);
    }
    return raw;
  }
  throw new TypeError(`BatchResponse ${name} requires a number or bigint`);
}

/** Read one `map<String, T>` member with the given per-entry value reader. */
function readStringMap(reader: StrictReader, readValue: (reader: StrictReader) => unknown): Record<string, unknown> {
  const count = reader.readMapHeader();
  const out: Record<string, unknown> = {};
  for (let i = 0; i < count; i += 1) {
    out[reader.readStr()] = readValue(reader);
  }
  return out;
}

/** Read one `map<OpSlot, T>` member: unsigned keys; the TS named side
 * carries each slot as its decimal string. */
function readSlotMap(reader: StrictReader, readValue: (reader: StrictReader) => unknown): Record<string, unknown> {
  const count = reader.readMapHeader();
  const out: Record<string, unknown> = {};
  for (let i = 0; i < count; i += 1) {
    const slot = String(reader.readU64());
    if (slot in out) throw decodeError(`duplicate operation slot ${slot}`);
    out[slot] = readValue(reader);
  }
  return out;
}

/** Write one `map<OpSlot, T>` member from decimal-slot keys. */
function writeSlotKeyMap(writer: WireWriter, value: unknown, what: string, writeValue: (writer: WireWriter, item: unknown) => void): void {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new TypeError(`BatchResponse ${what} requires an object map keyed by decimal operation slots`);
  }
  const record = value as Record<string, unknown>;
  writer.writeMapHeader(Object.keys(record).length);
  for (const key of Object.keys(record)) {
    if (!/^\d+$/.test(key)) {
      throw new TypeError(`BatchResponse ${what} keys must be decimal operation slots, got "${key}"`);
    }
    writer.writeUnsigned(BigInt(key));
    writeValue(writer, record[key]);
  }
}

/** One OpSlot plan entry: a decimal string or number; the TS named side
 * carries decimal strings (the demux maps slots back to public labels). */
function planEntry(item: unknown): bigint {
  const raw = typeof item === 'number' ? String(item) : item;
  if (typeof raw !== 'string' || !/^\d+$/.test(raw)) {
    throw new TypeError('BatchResponse execution_plan rows require decimal operation slots');
  }
  return BigInt(raw);
}

/** Write one `map<String, T>` member (insertion order, like Rust `TMap`). */
function writeStringMap(writer: WireWriter, value: unknown, what: string, writeValue: (writer: WireWriter, item: unknown) => void): void {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new TypeError(`BatchResponse ${what} requires an object map`);
  }
  const record = value as Record<string, unknown>;
  writer.writeMapHeader(Object.keys(record).length);
  for (const key of Object.keys(record)) {
    writer.writeStr(key);
    writeValue(writer, record[key]);
  }
}

export const BATCH_RESPONSE_ADAPTER: WireDictAdapter = {
  typeName: 'BatchResponse',

  read(reader: StrictReader, budget: number): unknown {
    if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
    const count = readWireStructHeader(reader);
    const seen = new Set<number>();
    const values = new Map<number, unknown>();
    let requiredSeen = 0;
    for (let entry = 0; entry < count; entry += 1) {
      const id = reader.readIdentifier('BatchResponse member id');
      // Plain derived struct (NO `deny_unknown_fields`): an unknown member
      // id is skipped with its value fully parsed.
      if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0 || id >= 7) {
        reader.skipValue(MAX_SKIP_DEPTH, 'BatchResponse unknown member');
        continue;
      }
      if (seen.has(id)) throw decodeError(`duplicate member index ${id}`);
      seen.add(id);
      if (id === 0 || id === 2 || id === 4) requiredSeen += 1;
      switch (id) {
        case 0:
          values.set(id, QUERY_VALUE_ADAPTER.read(reader, budget));
          break;
        case 1:
          values.set(id, readResultsMember(reader, budget));
          break;
        case 2: {
          const outer = reader.readArrayHeader();
          // `Vec<Vec<OpSlot>>`: each entry is an unsigned slot.
          const plan: string[][] = [];
          for (let i = 0; i < outer; i += 1) plan.push(readPlanRow(reader));
          values.set(id, plan);
          break;
        }
        case 3:
          // `TMap<OpSlot, TMap<OpSlot, EdgeKind>>`: unsigned slot keys.
          values.set(id, readSlotMap(reader, (entryReader) => readSlotMap(entryReader, (innerReader) => sliceCodec().read(innerReader, 'EdgeKind', budget))));
          break;
        case 4:
          values.set(id, reader.readU64());
          break;
        case 5:
          values.set(id, reader.peekByte() === 0xc0 ? (reader.readNil(), null) : sliceCodec().read(reader, 'TransactionInfo', budget));
          break;
        default:
          values.set(id, readStringMap(reader, (entryReader) => sliceCodec().read(entryReader, 'InternerDelta', budget)));
          break;
      }
    }
    if (requiredSeen < 3) {
      // serde `missing_field` on `id` / `execution_plan` /
      // `execution_time_us` — the `decode` class (no synthesized default).
      throw decodeError('missing required member (id / execution_plan / execution_time_us)');
    }
    return {
      id: values.get(0),
      results: values.get(1) ?? {},
      execution_plan: values.get(2) ?? [],
      edge_provenance: values.get(3) ?? {},
      execution_time_us: normalizeInt(values.get(4) as bigint),
      transaction: values.get(5) ?? null,
      interner_delta: values.get(6) ?? {},
    };
  },

  write(writer: WireWriter, value: unknown, budget: number): void {
    if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
    if (typeof value !== 'object' || value === null || Array.isArray(value)) {
      throw new TypeError('BatchResponse requires an object named-form value');
    }
    const record = value as Record<string, unknown>;
    for (const key of Object.keys(record)) {
      if (
        key !== 'id' && key !== 'results' && key !== 'execution_plan' &&
        key !== 'edge_provenance' && key !== 'execution_time_us' &&
        key !== 'transaction' && key !== 'interner_delta'
      ) {
        throw new TypeError(`BatchResponse named-form value has undeclared field "${key}"`);
      }
    }
    const id = record['id'];
    if (id === undefined) throw new TypeError('BatchResponse named-form value requires "id"');
    const executionTimeUs = record['execution_time_us'];
    if (executionTimeUs === undefined) {
      throw new TypeError('BatchResponse named-form value requires "execution_time_us"');
    }
    checkU64(executionTimeUs, 'execution_time_us');
    const executionPlan = record['execution_plan'] ?? [];
    if (!Array.isArray(executionPlan) || executionPlan.some((row) => !Array.isArray(row))) {
      throw new TypeError('BatchResponse execution_plan requires an array of arrays of decimal operation slots');
    }
    const edge = record['edge_provenance'] ?? {};
    const interner = record['interner_delta'] ?? {};
    const transaction = record['transaction'];
    // The plain `Serialize` derive: ids 0, 1, 2, 4 are ALWAYS written; 3/6
    // skip an empty map and 5 skips a `None` (the golden omission rule: the
    // MIN frame carries 0, 1, 2, 4 only).
    let emitted = 4;
    if (typeof edge === 'object' && edge !== null && Object.keys(edge).length > 0) emitted += 1;
    if (!isNone(transaction)) emitted += 1;
    if (typeof interner === 'object' && interner !== null && Object.keys(interner).length > 0) emitted += 1;
    writer.writeMapHeader(emitted);
    writer.writeUnsigned(0);
    QUERY_VALUE_ADAPTER.write(writer, id, budget);
    writer.writeUnsigned(1);
    writeResultsMember(writer, record['results'] ?? {}, budget);
    writer.writeUnsigned(2);
    writer.writeArrayHeader(executionPlan.length);
    for (const row of executionPlan as readonly unknown[][]) {
      writer.writeArrayHeader(row.length);
      for (const item of row) writer.writeUnsigned(planEntry(item));
    }
    if (typeof edge === 'object' && edge !== null && Object.keys(edge).length > 0) {
      writer.writeUnsigned(3);
      writeSlotKeyMap(writer, edge, 'edge_provenance', (edgeWriter, inner) =>
        writeSlotKeyMap(edgeWriter, inner, 'edge_provenance edge', (innerWriter, kind) =>
          sliceCodec().write(innerWriter, 'EdgeKind', kind, budget)));
    }
    writer.writeUnsigned(4);
    writer.writeUnsigned(checkU64(executionTimeUs, 'execution_time_us'));
    if (!isNone(transaction)) {
      writer.writeUnsigned(5);
      sliceCodec().write(writer, 'TransactionInfo', transaction, budget);
    }
    if (typeof interner === 'object' && interner !== null && Object.keys(interner).length > 0) {
      writer.writeUnsigned(6);
      writeStringMap(writer, interner, 'interner_delta', (deltaWriter, item) =>
        sliceCodec().write(deltaWriter, 'InternerDelta', item, budget));
    }
  },
};

/** Read one inner `Vec<String>` row of `execution_plan`. */
function readPlanRow(reader: StrictReader): string[] {
  const count = reader.readArrayHeader();
  const items: string[] = [];
  for (let i = 0; i < count; i += 1) items.push(String(reader.readU64()));
  return items;
}

/**
 * The `results` member: alias-directed. A designated grant alias
 * decodes through the slot-qualified grant reader; every other alias
 * keeps the generic slice `QueryResult` path unchanged.
 */
function readResultsMember(reader: StrictReader, budget: number): Record<string, unknown> {
  const count = reader.readMapHeader();
  const out: Record<string, unknown> = {};
  for (let i = 0; i < count; i += 1) {
    // `TMap<OpSlot, QueryResult>`: the wire keys are unsigned OpSlots; the
    // TS named side carries each slot as its decimal string (the demux maps
    // slots back to the public aliases).
    const slot = String(reader.readU64());
    const expectation = batchGrantSlotExpectations.get(slot);
    out[slot] = expectation !== undefined && !isEmptyResultSlot(reader.fork())
      ? readGrantResultSlot(reader, expectation)
      : sliceCodec().read(reader, 'QueryResult', budget);
  }
  return out;
}

/** Encode the `results` member (designated grant aliases keep the slot rule). */
function writeResultsMember(writer: WireWriter, value: unknown, budget: number): void {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new TypeError('BatchResponse results requires an object map');
  }
  const record = value as Record<string, unknown>;
  writer.writeMapHeader(Object.keys(record).length);
  for (const slot of Object.keys(record)) {
    if (!/^\d+$/.test(slot)) {
      throw new TypeError(`BatchResponse results keys must be decimal operation slots, got "${slot}"`);
    }
    writer.writeUnsigned(BigInt(slot));
    const expectation = batchGrantSlotExpectations.get(slot);
    const item = record[slot];
    if (expectation !== undefined && isGrantCarrier(item)) {
      encodeGrantResultSlot(writer, item);
    } else {
      sliceCodec().write(writer, 'QueryResult', item, budget);
    }
  }
}

function isGrantCarrier(item: unknown): item is CheckedGrant {
  return typeof item === 'object' && item !== null &&
    ((item as { kind?: unknown }).kind === 'subscribe' || (item as { kind?: unknown }).kind === 'unsubscribe');
}
