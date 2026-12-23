/**
 * Round C4m (task #2030) nested-batch oracles, byte-exact against the REAL
 * Rust goldens of `crates/query/shamir-query-types/src/wire/codec/tests/
 * derive/converted/roots_side/request_families/fixtures.rs`
 * (`SUB_BATCH_OP_NUMERIC` 53 B, `FOR_EACH_OP_NUMERIC` 59 B,
 * `BATCH_OP_BATCH_NUMERIC` 55 B, `BATCH_OP_FOR_EACH_NUMERIC` 61 B) and
 * `write_ops/for_each_op_tests.rs` (the two over-hole frames, 89/90 bytes)
 * with the typed refusals.
 */

import { describe, expect, it } from 'vitest';

import { WireStrictError } from '../../primitives/errors.js';
import { sliceDepthBudget, readSliceValue, writeSliceValue } from '../../root/nested.js';
import { StrictReader } from '../../primitives/reader.js';
import { WireWriter } from '../../primitives/writer.js';

/** fixtures.rs INNER_BATCH_NUMERIC: the 51-byte empty-queries batch
 * (ids {0, 2, 7, 8, 10}; nested batches inherit the scope table). */
const INNER_BATCH = [
  0x85, 0x00, 0x00, 0x02, 0xc2, 0x07, 0x80, 0x08, 0xc2, 0x0a, 0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02,
  0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05, 0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27,
  0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08, 0xce, 0x00, 0x01, 0x86, 0xa0, 0x09, 0xce, 0x00,
  0x0f, 0x42, 0x40,
];
/** fixtures.rs SUB_BATCH_OP_NUMERIC: SubBatchOp {batch} = 53 bytes. */
const SUB_BATCH_OP = [0x81, 0x00, ...INNER_BATCH];
/** fixtures.rs FOR_EACH_OP_NUMERIC: over=Int(7) bind_row slot 0 = 59 bytes. */
const FOR_EACH_OP = [0x83, 0x00, 0x81, 0x02, 0x07, 0x01, 0x00, 0x02, ...INNER_BATCH];
/** fixtures.rs BATCH_OP_BATCH_NUMERIC = `81 42` + SubBatchOp = 55 B. */
const BATCH_OP_BATCH = [0x81, 0x42, ...SUB_BATCH_OP];
/** fixtures.rs BATCH_OP_FOR_EACH_NUMERIC = `81 43` + ForEachOp = 61 B. */
const BATCH_OP_FOR_EACH = [0x81, 0x43, ...FOR_EACH_OP];
/** for_each_op_tests.rs EXECUTE_FRAME_C_BATCH: the 80-byte nested subframe
 * (numeric slot 0, IsNull over FieldId 21, NO member 13). */
const FRAME_C_BATCH = [
  0x85, 0x00, 0x00, 0x02, 0xc2, 0x07, 0x81, 0x00, 0x83, 0x00, 0x81, 0x00, 0x82, 0x00, 0xa5, 0x75,
  0x73, 0x65, 0x72, 0x73, 0x01, 0x82, 0x00, 0x91, 0x00, 0x01, 0xc2, 0x01, 0xc3, 0x03, 0x81, 0x09,
  0x81, 0x00, 0x91, 0x15, 0x08, 0xc2, 0x0a, 0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02, 0x1e, 0x03, 0xce,
  0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05, 0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27, 0x10, 0x07, 0xce,
  0x00, 0x0f, 0x42, 0x40, 0x08, 0xce, 0x00, 0x01, 0x86, 0xa0, 0x09, 0xce, 0x00, 0x0f, 0x42, 0x40,
];

function bytes(array: readonly number[]): Uint8Array {
  return new Uint8Array(array);
}

function hexOf(value: Uint8Array): string {
  return Array.from(value).map((byte) => byte.toString(16).padStart(2, '0')).join('');
}

function readSlice(array: readonly number[], type: string): unknown {
  const reader = new StrictReader(bytes(array));
  const value = readSliceValue(reader, type, sliceDepthBudget());
  reader.finish();
  return value;
}

function writeSlice(type: string, value: unknown): string {
  const writer = new WireWriter();
  writeSliceValue(writer, type, value, sliceDepthBudget());
  return hexOf(writer.finish());
}

describe('round C4m: the nested batch component', () => {
  it('SubBatchOp {batch} (53 B) and BatchOp::Batch (55 B) round trip the goldens exactly', () => {
    expect(SUB_BATCH_OP.length).toBe(53);
    expect(BATCH_OP_BATCH.length).toBe(55);
    const sub = readSlice(SUB_BATCH_OP, 'SubBatchOp') as Record<string, unknown>;
    expect(sub['bind']).toEqual({});
    expect(typeof (sub['batch'] as Record<string, unknown>)['queries']).toBe('object');
    expect(writeSlice('SubBatchOp', sub)).toBe(hexOf(bytes(SUB_BATCH_OP)));
    const op = readSlice(BATCH_OP_BATCH, 'BatchOp') as Record<string, unknown>;
    expect(op['variant']).toBe('batch');
    expect(writeSlice('BatchOp', op)).toBe(hexOf(bytes(BATCH_OP_BATCH)));
  });

  it('ForEachOp (59 B) and BatchOp::ForEach (61 B) round trip the goldens exactly', () => {
    expect(FOR_EACH_OP.length).toBe(59);
    expect(BATCH_OP_FOR_EACH.length).toBe(61);
    const each = readSlice(FOR_EACH_OP, 'ForEachOp') as Record<string, unknown>;
    expect(each['bind_row']).toBe(0n);
    expect(each['over']).toEqual({ variant: 'Int', value: 7 });
    expect(writeSlice('ForEachOp', each)).toBe(hexOf(bytes(FOR_EACH_OP)));
    const op = readSlice(BATCH_OP_FOR_EACH, 'BatchOp') as Record<string, unknown>;
    expect(op['variant']).toBe('for_each');
    expect(writeSlice('BatchOp', op)).toBe(hexOf(bytes(BATCH_OP_FOR_EACH)));
  });

  it('the over holes of for_each_op_tests.rs (89/90 B) round trip exactly', () => {
    // over = String("x") = {5: a"x"}; over = Param{slot 1} = {12: {0: 1}} —
    // prefix golden + the FRAME C batch tail (for_each_op_tests.rs 88-127),
    // whose tail here is the identical-shape nested subframe.
    const frameA = [0x83, 0x00, 0x81, 0x05, 0xa1, 0x78, 0x01, 0x00, 0x02, ...FRAME_C_BATCH];
    const frameB = [0x83, 0x00, 0x81, 0x0c, 0x81, 0x00, 0x01, 0x01, 0x00, 0x02, ...FRAME_C_BATCH];
    expect(frameA.length).toBe(89);
    expect(frameB.length).toBe(90);
    const valueA = readSlice(frameA, 'ForEachOp') as Record<string, unknown>;
    expect(valueA['bind_row']).toBe(0n);
    expect(valueA['over']).toEqual({ variant: 'String', value: 'x' });
    expect(writeSlice('ForEachOp', valueA)).toBe(hexOf(bytes(frameA)));
    const valueB = readSlice(frameB, 'ForEachOp') as Record<string, unknown>;
    expect(valueB['over']).toEqual({ variant: 'Param', slot: 1n });
    expect(writeSlice('ForEachOp', valueB)).toBe(hexOf(bytes(frameB)));
  });

  it('refuses the for_each_op_tests.rs typed-error frames', () => {
    // Undeclared member id 3 (deny_unknown_fields) -> decode.
    const unknown = [0x84, 0x00, 0x81, 0x05, 0xa1, 0x78, 0x01, 0x00, 0x02, ...INNER_BATCH, 0x03, 0xc0];
    try {
      readSlice(unknown, 'ForEachOp');
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('decode');
    }
    // Wrong member type: uint where... bind_row is numeric now; a STRING
    // bind_row is the wrong-type frame -> decode.
    const wrongBind = [0x83, 0x00, 0x81, 0x05, 0xa1, 0x78, 0x02, ...INNER_BATCH, 0x01, 0xa1, 0x70];
    try {
      readSlice(wrongBind, 'ForEachOp');
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('decode');
    }
    // Trailing bytes -> decode; a scalar at the struct site -> decode.
    const trailing = [0x83, 0x00, 0x81, 0x05, 0xa1, 0x78, 0x01, 0x00, 0x02, ...INNER_BATCH, 0xff];
    try {
      readSlice(trailing, 'ForEachOp');
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('decode');
    }
    try {
      readSlice([0xc0], 'ForEachOp');
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('decode');
    }
  });

  it('SubBatchOp refuses a missing batch, an unknown member and a wrong slot', () => {
    // Missing `batch` (id 0, no Rust default) -> decode.
    try {
      readSlice([0x81, 0x01, 0x80], 'SubBatchOp');
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('decode');
    }
    // Unknown member id 2 -> decode (deny_unknown_fields).
    try {
      readSlice([0x82, 0x00, ...SUB_BATCH_OP.slice(2), 0x02, 0xc0], 'SubBatchOp');
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('decode');
    }
    // Wrong slot: nil where the batch struct lives -> decode.
    try {
      readSlice([0x81, 0x00, 0xc0], 'SubBatchOp');
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('decode');
    }
  });
});
