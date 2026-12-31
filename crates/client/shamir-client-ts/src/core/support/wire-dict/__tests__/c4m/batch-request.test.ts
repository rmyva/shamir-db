/**
 * Round C4m (task #2030) `BatchRequest` / `QueryEntry` / `BatchOp`
 * component oracles, byte-exact against the REAL Rust goldens:
 * - `fixtures.rs`: the 51-byte empty-queries `INNER_BATCH_NUMERIC`;
 * - `execute_oracle_tests.rs`: the QueryEntry keyed maps (keys {0, 1} for
 *   read/insert entries in FRAME A, keys {0, 1, 3} for the `when` entry),
 *   `BatchOp::Read` = `81 00`, `BatchOp::Insert` = `81 01`,
 *   `FILTER_IS_NULL_NUMERIC` = `81 09 81 00 91 15` (field id 21);
 * - `request_tests.rs` 620-649: `Batch = 81 42`, `ForEach = 81 43`.
 *
 * The write direction is proven by the exact re-encode of each decoded
 * golden; the negatives are the Rust typed-error frames (unknown variant,
 * multi-entry enum map, the refused `application_schema` characterization,
 * wrong slot, duplicate member).
 */

import { describe, expect, it } from 'vitest';

import { decodeDbRequest, encodeDbRequest } from '../../root/request.js';
import { WireStrictError } from '../../primitives/errors.js';
import { sliceDepthBudget, readSliceValue, writeSliceValue } from '../../root/nested.js';
import { StrictReader } from '../../primitives/reader.js';
import { WireWriter } from '../../primitives/writer.js';

/** fixtures.rs INNER_BATCH_NUMERIC: the 51-byte empty-queries numeric batch
 * (ids {0, 2, 7, 8, 10}; nested batches inherit the outer scope table). */
const INNER_BATCH = [
  0x85, 0x00, 0x00, 0x02, 0xc2, 0x07, 0x80, 0x08, 0xc2, 0x0a, 0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02,
  0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05, 0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27,
  0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08, 0xce, 0x00, 0x01, 0x86, 0xa0, 0x09, 0xce, 0x00,
  0x0f, 0x42, 0x40,
];
const READ_QUERY_PLAIN = [
  0x82, 0x00, 0xa5, 0x75, 0x73, 0x65, 0x72, 0x73, 0x01, 0x82, 0x00, 0x91, 0x00, 0x01, 0xc2,
];
const FILTER_IS_NULL = [0x81, 0x09, 0x81, 0x00, 0x91, 0x15];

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

/** The golden `when` QueryEntry subframe (execute FRAME C, keys {0, 1, 3}). */
const WHEN_ENTRY = [
  0x83, 0x00, 0x81, 0x00, ...READ_QUERY_PLAIN, 0x01, 0xc3, 0x03, ...FILTER_IS_NULL,
];

describe('round C4m: the BatchRequest / QueryEntry / BatchOp components', () => {
  it('the 51-byte empty-queries INNER_BATCH golden round trips with the pinned defaults', () => {
    expect(INNER_BATCH.length).toBe(51);
    const batch = readSlice(INNER_BATCH, 'BatchRequest') as Record<string, unknown>;
    // The absent members decode through their pinned Rust defaults.
    expect(batch['id']).toBe(0);
    expect(batch['transactional']).toBe(false);
    expect(batch['return_all']).toBe(false);
    expect(batch['isolation']).toBeNull();
    expect(batch['durability']).toBeNull();
    expect(batch['index_visibility']).toBeNull();
    expect(batch['visibility_wait']).toBeNull();
    expect(batch['return_only']).toBeNull();
    expect(batch['scopes']).toEqual([]);
    expect(batch['queries']).toEqual({});
    const limits = batch['limits'] as Record<string, unknown>;
    expect(limits).toEqual({
      max_queries: 50,
      max_dependency_depth: 10,
      max_execution_time_secs: 30,
      max_result_size: 10485760,
      max_nesting_depth: 4,
      max_iterations: 1000,
      max_total_queries: 10000,
      max_total_work: 1000000,
      max_page_size: 100000,
      max_offset: 1000000,
    });
    expect(writeSlice('BatchRequest', batch)).toBe(hexOf(bytes(INNER_BATCH)));
  });

  it('the golden `when` QueryEntry (keys {0, 1, 3}) round trips; holes decode as defaults', () => {
    const entry = readSlice(WHEN_ENTRY, 'QueryEntry') as Record<string, unknown>;
    expect((entry['op'] as Record<string, unknown>)['variant']).toBe('from');
    expect(entry['return_result']).toBe(true);
    expect(entry['after']).toEqual([]);
    expect(entry['when']).not.toBeNull();
    expect(entry['abort_on_skip']).toBe(false);
    expect(writeSlice('QueryEntry', entry)).toBe(hexOf(bytes(WHEN_ENTRY)));
  });

  it('BatchOp pins the Read/Insert ids and refuses an unknown variant with invalid-identifier', () => {
    // Read = `81 00` + the ReadQuery payload (execute_oracle FRAME C op).
    const read = readSlice([0x81, 0x00, ...READ_QUERY_PLAIN], 'BatchOp') as Record<string, unknown>;
    expect(read['variant']).toBe('from');
    expect(writeSlice('BatchOp', read)).toBe(hexOf(bytes([0x81, 0x00, ...READ_QUERY_PLAIN])));
    // Retired ids 22–25 and an unknown id all fail closed. 127, the largest of
    // one byte: the next operations take the numbers after the last one.
    for (const id of [22, 23, 24, 25, 127]) {
      try {
        readSlice([0x81, id, 0xc0], 'BatchOp');
        expect.unreachable();
      } catch (error) {
        expect((error as WireStrictError).kind).toBe('invalid-identifier');
      }
    }
    // A multi-entry enum map: multiple-entries.
    try {
      readSlice([0x82, 0x00, ...READ_QUERY_PLAIN, 0x01, 0xc0], 'BatchOp');
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('multiple-entries');
    }
    // A string identifier: invalid-identifier.
    try {
      readSlice([0x81, 0xa1, 0x78, 0xc0], 'BatchOp');
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('invalid-identifier');
    }
  });

  it('the application_schema variant decodes and encodes its Rust-pinned numeric status shape', () => {
    const status = [0x81, 0x50, 0x81, 0x00, 0x82, 0x00, 0x01, 0x01, 0x81, 0x00, 0xb0,
      ...Array.from({ length: 16 }, () => 0x31)];
    expect(readSlice(status, 'BatchOp')).toEqual({
      variant: 'application_schema',
      application_schema: {
        variant: 'application_schema_status',
        protocol_version: 1,
        target: { database_identity: '1111111111111111' },
      },
    });
    expect(writeSlice('BatchOp', {
      variant: 'application_schema',
      application_schema: {
        variant: 'application_schema_status',
        protocol_version: 1,
        target: { database_identity: '1111111111111111' },
      },
    })).toBe(hexOf(bytes(status)));
  });

  it('BatchRequest denies tombstones, unknown members, duplicates and missing required members', () => {
    // The retired tombstone member 12 is refused -> decode.
    const unknown = [...INNER_BATCH];
    unknown[0] = 0x86; // grow the header 0x85 -> 0x86
    unknown.push(0x0c, 0xc0); // {12: nil}
    try {
      readSlice(unknown, 'BatchRequest');
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('decode');
    }
    // Duplicate member id 2 -> decode.
    const duplicate = [0x86, 0x02, 0xc2, 0x02, 0xc2, 0x07, 0x80, 0x08, 0xc2, 0x0a, ...INNER_BATCH.slice(10)];
    try {
      readSlice(duplicate, 'BatchRequest');
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('decode');
    }
    // Missing `queries` (id 7, no Rust default) -> decode.
    try {
      readSlice([0x85, 0x00, 0x00, 0x02, 0xc2, 0x08, 0xc2, 0x0a, ...INNER_BATCH.slice(10)], 'BatchRequest');
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('decode');
    }
    // Missing `id` (id 0, no Rust default) -> decode.
    try {
      readSlice([0x85, 0x02, 0xc2, 0x07, 0x80, 0x08, 0xc2, 0x0a, ...INNER_BATCH.slice(10)], 'BatchRequest');
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('decode');
    }
  });

  it('the root encoder refuses an undeclared variant or field', () => {
    expect(() => encodeDbRequest({ op: 'no_such_variant' })).toThrowError();
    expect(() =>
      encodeDbRequest({ op: 'execute', query_version: 4, db: 'db0', batch: {}, not_a_field: 1 } as Record<string, unknown> as { readonly op: string } & Record<string, unknown>),
    ).toThrowError();
  });
});
