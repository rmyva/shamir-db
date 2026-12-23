/**
 * The `ForEachOp` adapter (round C4m, task #2030): the payload of the
 * `BatchOp::ForEach` variant (declaration id 67, the data-dependent loop,
 * #653; `crates/query/shamir-query-types/src/ops/batch/for_each_op.rs`),
 * pinned by the converted oracle `converted/roots_side/write_ops/
 * for_each_op_tests.rs` (the two over-hole frames, 89/90 bytes, and the
 * typed refusals) and the `BATCH_OP_FOR_EACH_NUMERIC` /
 * `FOR_EACH_OP_NUMERIC` / `TX_EXECUTE_NESTED_NUMERIC` goldens of
 * `request_tests.rs` 588-617, 732-748.
 *
 * Numeric wire rule — a member-id keyed map `0=over, 1=bind_row, 2=batch`
 * (`deny_unknown_fields`; the `for_each` serde rename affects ONLY the
 * named key, the numeric form uses the declaration index 2): all three
 * members have NO default and NO skip attribute — every one is ALWAYS
 * written and a missing member is the `decode` class.
 *
 * Named-form TS value: `{ over, bind_row (numeric BindingSlot), batch }`. The recursion bound is
 * the shared slice depth budget, decremented at THIS adapter's `batch`
 * member (the cycle back edge `ForEachOp → BatchRequest`).
 */

import { WireStrictError } from '../../primitives/errors.js';
import { type StrictReader } from '../../primitives/reader.js';
import { type WireWriter } from '../../primitives/writer.js';
import { sliceCodec } from '../slice-codec.js';
import type { WireDictAdapter } from '../adapter.js';

function decodeError(message: string): WireStrictError {
  return new WireStrictError('decode', `ForEachOp: ${message}`);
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

export const FOR_EACH_OP_ADAPTER: WireDictAdapter = {
  typeName: 'ForEachOp',

  read(reader: StrictReader, budget: number): unknown {
    if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
    const count = readWireStructHeader(reader);
    const seen = new Set<number>();
    const values = new Map<number, unknown>();
    for (let entry = 0; entry < count; entry += 1) {
      const id = reader.readIdentifier('ForEachOp member id');
      if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0 || id >= 3) {
        throw decodeError(`denies the unknown member index ${String(id)}`);
      }
      if (seen.has(id)) throw decodeError(`duplicate member index ${id}`);
      seen.add(id);
      switch (id) {
        case 0:
          values.set(id, sliceCodec().read(reader, 'FilterValue', budget));
          break;
        case 1:
          // `BindingSlot(u64)` — a numeric loop-element slot.
          values.set(id, reader.readU64());
          break;
        default:
          // The cycle back edge: the nested `BatchRequest` costs one level
          // of the shared depth budget (see the adapter doc).
          values.set(id, sliceCodec().read(reader, 'BatchRequest', budget - 1));
          break;
      }
    }
    if (seen.size !== 3) {
      // serde `missing_field` on `over` / `bind_row` / `batch` — no member
      // of this struct carries a Rust default.
      throw decodeError('missing required member (over / bind_row / batch)');
    }
    return {
      over: values.get(0),
      bind_row: values.get(1),
      batch: values.get(2),
    };
  },

  write(writer: WireWriter, value: unknown, budget: number): void {
    if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
    if (typeof value !== 'object' || value === null || Array.isArray(value)) {
      throw new TypeError('ForEachOp requires an object named-form value');
    }
    const record = value as Record<string, unknown>;
    for (const key of Object.keys(record)) {
      if (key !== 'over' && key !== 'bind_row' && key !== 'batch') {
        throw new TypeError(`ForEachOp named-form value has undeclared field "${key}"`);
      }
    }
    for (const key of ['over', 'bind_row', 'batch']) {
      if (record[key] === undefined) {
        throw new TypeError(`ForEachOp named-form value requires "${key}"`);
      }
    }
    // `BindingSlot(u64)` decodes to the strict reader's `bigint` form; the
    // JS-number form is accepted too (the writeUnsigned target is shared).
    const bindRow = record['bind_row'];
    const bindRowOk = (typeof bindRow === 'number' && Number.isSafeInteger(bindRow) && bindRow >= 0)
      || (typeof bindRow === 'bigint' && bindRow >= 0n);
    if (!bindRowOk || (typeof bindRow !== 'number' && typeof bindRow !== 'bigint')) {
      throw new TypeError('ForEachOp bind_row requires an unsigned binding slot');
    }
    writer.writeMapHeader(3);
    writer.writeUnsigned(0);
    sliceCodec().write(writer, 'FilterValue', record['over'], budget);
    writer.writeUnsigned(1);
    writer.writeUnsigned(bindRow);
    writer.writeUnsigned(2);
    sliceCodec().write(writer, 'BatchRequest', record['batch'], budget - 1);
  },
};
