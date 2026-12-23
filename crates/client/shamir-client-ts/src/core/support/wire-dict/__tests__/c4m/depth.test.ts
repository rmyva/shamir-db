/**
 * Round C4m (task #2030) depth boundary oracle for the recursive batch
 * component: the cycle `BatchRequest → QueryEntry → BatchOp::Batch →
 * SubBatchOp → BatchRequest` is bounded by the table-derived
 * `SLICE_DEPTH_BUDGET`, decremented ONCE per nesting level at the
 * `SubBatchOp.batch` back edge (and at `ForEachOp.batch`), so the TS bound
 * matches the Rust `max_nesting_depth` default (4) rather than the
 * per-member recursion cost.
 *
 * The nesting frames are COMPOSED from the copied Rust goldens of
 * `converted/roots_side/request_tests.rs` (INNER_BATCH_NUMERIC 51 B wrapped
 * by the golden one-entry `SubBatchOp` / `QueryEntry` / `BatchOp::Batch`
 * shapes, request_families/fixtures.rs) — each level is golden bytes, only the
 * recursion is programmatic. An over-depth input (one level past the
 * budget) is refused with the `decode` class in both directions.
 */

import { describe, expect, it } from 'vitest';

import { WireStrictError } from '../../primitives/errors.js';
import { sliceDepthBudget, readSliceValue, writeSliceValue } from '../../root/nested.js';
import { StrictReader } from '../../primitives/reader.js';
import { WireWriter } from '../../primitives/writer.js';

/** fixtures.rs INNER_BATCH_NUMERIC: the 51-byte empty-queries batch
 * (ids {0, 2, 7, 8, 10}; the queries map hole sits at index 6). */
const INNER_BATCH = [
  0x85, 0x00, 0x00, 0x02, 0xc2, 0x07, 0x80, 0x08, 0xc2, 0x0a, 0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02,
  0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05, 0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27,
  0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08, 0xce, 0x00, 0x01, 0x86, 0xa0, 0x09, 0xce, 0x00,
  0x0f, 0x42, 0x40,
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

/**
 * Compose one nesting level AROUND `inner` (a BatchRequest subframe): the
 * golden one-level shape `SubBatchOp {batch}` → `BatchOp::Batch` (`81 42`)
 * → `QueryEntry {0, 1}` → numeric slot 0 → `BatchRequest` (the INNER_BATCH
 * golden with the inner frame replacing the empty queries map `80`).
 */
function nestingLevel(inner: readonly number[]): number[] {
  const batchRequest = [
    ...INNER_BATCH.slice(0, 6), // 85 00 00 02 c2 07 — header + entries {0, 2} + key 7
    0x81, 0x00, // one numeric OpSlot key 0 (wire queries keys are STRICT u64 slots; batch_request.rs deserialize_query_slots)
    0x82, 0x00, 0x81, 0x42, // QueryEntry {0: BatchOp::Batch = `81 42`}
    0x81, 0x00, // SubBatchOp {0: batch} — the golden one-member struct map
    ...inner, // the nested BatchRequest subframe at the SubBatchOp.batch member
    0x01, 0xc3, // return_result
    ...INNER_BATCH.slice(7), // 08 c2 0a + LIMITS
  ];
  return batchRequest;
}

describe('round C4m: the recursive batch depth boundary', () => {
  it('the depth budget is table-derived and leaves room for nested batches', () => {
    expect(sliceDepthBudget()).toBeGreaterThanOrEqual(5);
  });

  it('one nested sub-batch level round trips exactly at the golden bytes', () => {
    const level1 = nestingLevel(INNER_BATCH);
    const batch = readSlice(level1, 'BatchRequest') as Record<string, unknown>;
    const queries = batch['queries'] as Record<string, unknown>;
    const entry = queries['0'] as Record<string, unknown>;
    expect((entry['op'] as Record<string, unknown>)['variant']).toBe('batch');
    expect(writeSlice('BatchRequest', batch)).toBe(hexOf(bytes(level1)));
  });

  it('the deepest in-budget chain decodes and re-encodes; one level past fails closed', () => {
    const deepest = sliceDepthBudget() - 1;
    let frame: number[] = INNER_BATCH;
    for (let level = 0; level < deepest; level += 1) {
      frame = nestingLevel(frame);
    }
    const value = readSlice(frame, 'BatchRequest') as Record<string, unknown>;
    expect(writeSlice('BatchRequest', value)).toBe(hexOf(bytes(frame)));
    // Over-depth input: ONE level past the budget is refused (read and write).
    const over = nestingLevel(frame);
    try {
      readSlice(over, 'BatchRequest');
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('decode');
    }
    expect(() => writeSlice('BatchRequest', { queries: { q: { op: { variant: 'batch', batch: value }, return_result: true } } }))
      .toThrowError();
  });
});
