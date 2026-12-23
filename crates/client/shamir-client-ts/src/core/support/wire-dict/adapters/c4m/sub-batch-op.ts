/**
 * The `SubBatchOp` adapter (round C4m, task #2030): the payload of the
 * `BatchOp::Batch` variant (declaration id 66) and of
 * `DeliverMode::Batch` (`crates/query/shamir-query-types/src/ops/batch/
 * sub_batch_op.rs`), pinned by the converted oracle
 * `converted/roots_side/request_tests.rs` 620-649 (`SUB_BATCH_OP_NUMERIC`,
 * 55 bytes: `81 00` + the 53-byte `INNER_BATCH_NUMERIC`) and the 216-byte
 * `TX_EXECUTE_NESTED_NUMERIC` frame.
 *
 * Numeric wire rule — a member-id keyed map `0=batch, 1=bind`
 * (`deny_unknown_fields`): `batch` is ALWAYS written; `bind` (the
 * `TMap<String, FilterValue>` with `default` + `skip_serializing_if =
 * "TMap::is_empty"`) skips an empty map and decodes an absent member as
 * `{}`. A missing `batch` member is the `decode` class.
 *
 * Named-form TS value: `{ batch, bind }`. The recursion bound is the shared
 * slice depth budget, decremented at THIS adapter's `batch` member (the
 * cycle back edge `SubBatchOp → BatchRequest`), so a nested batch chain is
 * bounded by `sliceDepthBudget()` exactly like the Rust `max_nesting_depth`.
 */

import { WireStrictError } from '../../primitives/errors.js';
import { type StrictReader } from '../../primitives/reader.js';
import { type WireWriter } from '../../primitives/writer.js';
import { sliceCodec } from '../slice-codec.js';
import type { WireDictAdapter } from '../adapter.js';

function decodeError(message: string): WireStrictError {
  return new WireStrictError('decode', `SubBatchOp: ${message}`);
}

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

function readBindMap(reader: StrictReader, budget: number): Record<string, unknown> {
  const count = reader.readMapHeader();
  const out: Record<string, unknown> = {};
  for (let i = 0; i < count; i += 1) {
    // `TMap<BindingSlot, FilterValue>`: unsigned keys; the TS named side
    // carries each binding slot as its decimal string.
    const slot = String(reader.readU64());
    if (slot in out) throw decodeError(`duplicate binding slot ${slot}`);
    out[slot] = sliceCodec().read(reader, 'FilterValue', budget);
  }
  return out;
}

export const SUB_BATCH_OP_ADAPTER: WireDictAdapter = {
  typeName: 'SubBatchOp',

  read(reader: StrictReader, budget: number): unknown {
    if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
    const count = readWireStructHeader(reader);
    const seen = new Set<number>();
    const values = new Map<number, unknown>();
    for (let entry = 0; entry < count; entry += 1) {
      const id = reader.readIdentifier('SubBatchOp member id');
      if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0 || id >= 2) {
        throw decodeError(`denies the unknown member index ${String(id)}`);
      }
      if (seen.has(id)) throw decodeError(`duplicate member index ${id}`);
      seen.add(id);
      if (id === 0) {
        // The cycle back edge: the nested `BatchRequest` costs one level of
        // the shared depth budget (see the adapter doc).
        values.set(id, sliceCodec().read(reader, 'BatchRequest', budget - 1));
      } else {
        values.set(id, readBindMap(reader, budget));
      }
    }
    if (!seen.has(0)) {
      // serde `missing_field` on `batch` — no Rust default exists.
      throw decodeError('missing required member (batch)');
    }
    return { batch: values.get(0), bind: values.get(1) ?? {} };
  },

  write(writer: WireWriter, value: unknown, budget: number): void {
    if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
    if (typeof value !== 'object' || value === null || Array.isArray(value)) {
      throw new TypeError('SubBatchOp requires an object named-form value');
    }
    const record = value as Record<string, unknown>;
    for (const key of Object.keys(record)) {
      if (key !== 'batch' && key !== 'bind') {
        throw new TypeError(`SubBatchOp named-form value has undeclared field "${key}"`);
      }
    }
    if (record['batch'] === undefined) throw new TypeError('SubBatchOp named-form value requires "batch"');
    const bind = record['bind'] ?? {};
    let emitted = 1;
    if (typeof bind === 'object' && bind !== null && Object.keys(bind).length > 0) emitted += 1;
    writer.writeMapHeader(emitted);
    writer.writeUnsigned(0);
    sliceCodec().write(writer, 'BatchRequest', record['batch'], budget - 1);
    if (emitted === 2) {
      writer.writeUnsigned(1);
      if (typeof bind !== 'object' || bind === null) throw new TypeError('SubBatchOp bind requires an object map');
      const bindRecord = bind as Record<string, unknown>;
      writer.writeMapHeader(Object.keys(bindRecord).length);
      for (const key of Object.keys(bindRecord)) {
        if (!/^\d+$/.test(key)) {
          throw new TypeError(`SubBatchOp bind keys must be decimal binding slots, got "${key}"`);
        }
        writer.writeUnsigned(BigInt(key));
        sliceCodec().write(writer, 'FilterValue', bindRecord[key], budget);
      }
    }
  },
};
