/**
 * Round C4m (task #2030) root oracles: the `DbRequest::Execute` and
 * `DbRequest::TxExecute` roots over the adapter-owned `BatchRequest`,
 * byte-exact against the REAL Rust wire goldens of
 * `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/
 * roots_side/execute_oracle_tests.rs` (frames A/B/C, 460-620) and
 * `roots_side/request_families/fixtures.rs` (`TX_EXECUTE_NESTED_NUMERIC`
 * 226 B). The `queries` map keys are NUMERIC OpSlot u64s (the TS named
 * side carries each slot as its decimal string); the §B member-13 scope
 * table `[["main", bin16 00..0f]]` rides the outermost batch only.
 *
 * Every accept frame is composed from the copied Rust golden fragments
 * (never hand-encoded); the write direction is proven by the exact
 * re-encode `encodeDbRequest(decodeDbRequest(bytes)) === bytes`.
 */

import { describe, expect, it } from 'vitest';

import { decodeDbRequest, encodeDbRequest } from '../../root/request.js';
import { WireStrictError } from '../../primitives/errors.js';

/** Rust-oracle byte fragments (execute_oracle_tests.rs 226-333). */
const LIMITS = [
  0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05,
  0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08, 0xce, 0x00,
  0x01, 0x86, 0xa0, 0x09, 0xce, 0x00, 0x0f, 0x42, 0x40,
];
const SCOPES = [
  0x0d, 0x91, 0x92, 0xa4, 0x6d, 0x61, 0x69, 0x6e, 0xc4, 0x10, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05,
  0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
];
const READ_QUERY_PLAIN = [
  0x82, 0x00, 0xa5, 0x75, 0x73, 0x65, 0x72, 0x73, 0x01, 0x82, 0x00, 0x91, 0x00, 0x01, 0xc2,
];
const FILTER_IS_NULL = [0x81, 0x09, 0x81, 0x00, 0x91, 0x15];
const FILTER_EQ = [
  0x81, 0x00, 0x82, 0x00, 0x91, 0x02, 0x01, 0x81, 0x05, 0xa6, 0x61, 0x63, 0x74, 0x69, 0x76, 0x65,
];
/** ENTRY_R_NUMERIC (34 B): read with the ["hot","users"] TableRef array. */
const ENTRY_R = [
  0x82, 0x00, 0x81, 0x00, 0x83, 0x00, 0x92, 0xa3, 0x68, 0x6f, 0x74, 0xa5, 0x75, 0x73, 0x65, 0x72,
  0x73, 0x01, 0x82, 0x00, 0x91, 0x00, 0x01, 0xc2, 0x05, 0x81, 0x00, 0x82, 0x00, 0x05, 0x01, 0x0a,
  0x01, 0xc3,
];
/** ENTRY_I_NUMERIC (14 B): default-repo bare-string insert — QueryEntry
 * {0: BatchOp::Insert}, whose InsertOp map is `{0: "users"}` (the Rust
 * oracle pins `ENTRY_I_NUMERIC[..5] = 82 00 81 01 81`). */
const ENTRY_I = [
  0x82, 0x00, 0x81, 0x01, 0x81, 0x00, 0xa5, 0x75, 0x73, 0x65, 0x72, 0x73, 0x01, 0xc3,
];
/** The `when` entry (28 B): QueryEntry keys {0, 1, 3}. */
const WHEN_ENTRY = [0x83, 0x00, 0x81, 0x00, ...READ_QUERY_PLAIN, 0x01, 0xc3, 0x03, ...FILTER_IS_NULL];
/** Execute root head: {2: payload}, payload {0:5, 1:"db0", 2: batch}. */
const EXECUTE_HEAD = [0x81, 0x02, 0x83, 0x00, 0x05, 0x01, 0xa3, 0x64, 0x62, 0x30, 0x02];
/** Batch head: ids {0, 2, 7, 8, 10, 13} written. */
const BATCH_HEAD = [0x86, 0x00, 0x00, 0x02, 0xc2, 0x07];
/** Batch tail: return_all, limits, §B scope table. */
const BATCH_TAIL = [0x08, 0xc2, 0x0a, ...LIMITS, ...SCOPES];
/** FRAME B (where filter): slot 0 read with ReadQuery keys {0, 1, 2}. */
const FRAME_B = [
  ...EXECUTE_HEAD, ...BATCH_HEAD,
  0x81, 0x00, // one numeric slot 0
  0x82, 0x00, 0x81, 0x00, // QueryEntry {0: BatchOp::Read}
  0x83, 0x00, 0xa5, 0x75, 0x73, 0x65, 0x72, 0x73, 0x01, 0x82, 0x00, 0x91, 0x00, 0x01, 0xc2, 0x02,
  ...FILTER_EQ, 0x01, 0xc3,
  ...BATCH_TAIL,
];
/** FRAME C (when entry): slot 0, QueryEntry keys {0, 1, 3}. */
const FRAME_C = [
  ...EXECUTE_HEAD, ...BATCH_HEAD,
  0x81, 0x00, // one numeric slot 0
  ...WHEN_ENTRY,
  ...BATCH_TAIL,
];
/** FRAME A: slots {0: read, 1: insert, 2: when entry}. */
const FRAME_A = [
  ...EXECUTE_HEAD, ...BATCH_HEAD,
  0x83, // three numeric slots
  0x00, ...ENTRY_R,
  0x01, ...ENTRY_I,
  0x02, ...WHEN_ENTRY,
  ...BATCH_TAIL,
];
/** fixtures.rs TX_EXECUTE_NESTED_NUMERIC: the 226-byte nested TxExecute. */
const TX_EXECUTE_NESTED = [
  0x81, 0x05, //
  0x84, 0x00, 0x05, 0x01, 0xa3, 0x64, 0x62, 0x30, 0x02, 0x09, 0x03, //
  0x86, 0x00, 0x00, 0x02, 0xc2, 0x07, //
  0x82, // queries: {0: sub-batch entry, 1: for-each entry}
  0x00, // slot 0
  0x82, 0x00, // QueryEntry {0: BatchOp::Batch(...)}
  0x81, 0x42, // BatchOp::Batch = {66: payload}
  0x81, 0x00, // SubBatchOp {0: batch}
  0x85, 0x00, 0x00, 0x02, 0xc2, 0x07, 0x80, 0x08, 0xc2, 0x0a, //
  0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05,
  0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08, 0xce, 0x00,
  0x01, 0x86, 0xa0, 0x09, 0xce, 0x00, 0x0f, 0x42, 0x40, //
  0x01, 0xc3, // return_result
  0x01, // slot 1
  0x84, 0x00, // QueryEntry {0: BatchOp::ForEach(...)}
  0x81, 0x43, // BatchOp::ForEach = {67: payload}
  0x83, 0x00, 0x81, 0x02, 0x07, 0x01, 0x00, 0x02, // ForEachOp
  0x85, 0x00, 0x00, 0x02, 0xc2, 0x07, 0x80, 0x08, 0xc2, 0x0a, //
  0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05,
  0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08, 0xce, 0x00,
  0x01, 0x86, 0xa0, 0x09, 0xce, 0x00, 0x0f, 0x42, 0x40, //
  0x01, 0xc3, // return_result
  0x02, 0x91, 0x00, // after = [slot 0]
  0x03, 0x81, 0x09, 0x81, 0x00, 0x91, 0x15, // when: IsNull path [21]
  0x08, 0xc2, 0x0a, //
  0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05,
  0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08, 0xce, 0x00,
  0x01, 0x86, 0xa0, 0x09, 0xce, 0x00, 0x0f, 0x42, 0x40, //
  0x0d, 0x91, 0x92, 0xa4, 0x6d, 0x61, 0x69, 0x6e, 0xc4, 0x10, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05,
  0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
];

function bytes(array: readonly number[]): Uint8Array {
  return new Uint8Array(array);
}

function hexOf(value: Uint8Array): string {
  return Array.from(value).map((byte) => byte.toString(16).padStart(2, '0')).join('');
}

/** Decode the copied batch subframe by wrapping it in a throwaway root. */
function decodeBatch(subframe: readonly number[]): unknown {
  const root = decodeDbRequest(bytes([...EXECUTE_HEAD, ...subframe]));
  return (root as Record<string, unknown>)['batch'];
}

describe('round C4m: the Execute / TxExecute roots', () => {
  it('FRAME A (read + insert + when) round trips the copied Rust golden bytes exactly', () => {
    const decoded = decodeDbRequest(bytes(FRAME_A));
    expect(decoded['op']).toBe('execute');
    expect(decoded['query_version']).toBe(5);
    expect(decoded['db']).toBe('db0');
    const batch = decoded['batch'] as Record<string, unknown>;
    // The queries map keys are the NUMERIC OpSlots as decimal strings.
    expect(Object.keys(batch['queries'] as Record<string, unknown>).sort()).toEqual(['0', '1', '2']);
    expect(batch['scopes']).toEqual([['main', new Uint8Array(Array.from({ length: 16 }, (_, i) => i))]]);
    expect(hexOf(encodeDbRequest(decoded))).toBe(hexOf(bytes(FRAME_A)));
  });

  it('FRAME B (where filter) round trips the copied Rust golden bytes exactly', () => {
    const decoded = decodeDbRequest(bytes(FRAME_B));
    expect(decoded['op']).toBe('execute');
    expect(hexOf(encodeDbRequest(decoded))).toBe(hexOf(bytes(FRAME_B)));
  });

  it('FRAME C (when entry) round trips the copied Rust golden bytes exactly in both directions', () => {
    const decoded = decodeDbRequest(bytes(FRAME_C));
    expect(decoded['op']).toBe('execute');
    expect(decoded['tx_handle']).toBeUndefined();
    expect(hexOf(encodeDbRequest(decoded))).toBe(hexOf(bytes(FRAME_C)));
    // Write direction from the independently rebuilt value (the golden
    // subframe decoded, then re-wrapped).
    expect(hexOf(encodeDbRequest({
      op: 'execute',
      query_version: 5,
      db: 'db0',
      batch: decodeBatch([0x86, 0x00, 0x00, 0x02, 0xc2, 0x07, 0x81, 0x00, ...WHEN_ENTRY, 0x08, 0xc2, 0x0a, ...LIMITS, ...SCOPES]),
    } as { readonly op: string } & Record<string, unknown>)))
      .toBe(hexOf(bytes(FRAME_C)));
  });

  it('the nested TxExecute golden (226 bytes) round trips and identifies every root field', () => {
    expect(TX_EXECUTE_NESTED.length).toBe(226);
    const decoded = decodeDbRequest(bytes(TX_EXECUTE_NESTED));
    expect(decoded['op']).toBe('tx_execute');
    expect(decoded['query_version']).toBe(5);
    expect(decoded['db']).toBe('db0');
    expect(decoded['tx_handle']).toBe(9);
    const batch = decoded['batch'] as Record<string, unknown>;
    expect(Object.keys(batch['queries'] as Record<string, unknown>).sort()).toEqual(['0', '1']);
    expect(hexOf(encodeDbRequest(decoded))).toBe(hexOf(bytes(TX_EXECUTE_NESTED)));
  });

  it('refuses the Rust-oracle malformed bodies with the typed classes', () => {
    // TxExecute payload missing the required `batch` field (id 3) -> decode.
    expect(() => decodeDbRequest(bytes([0x81, 0x05, 0x83, 0x00, 0x04, 0x01, 0xa3, 0x64, 0x62, 0x30, 0x02, 0x09])))
      .toThrowError(WireStrictError);
    // Scalar root payload where the TxExecute struct map lives -> decode.
    try {
      decodeDbRequest(bytes([0x81, 0x05, 0x09]));
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('decode');
    }
    // Positional payload array -> positional-struct.
    try {
      decodeDbRequest(bytes([0x81, 0x05, 0x94, 0x04, 0xa3, 0x64, 0x62, 0x30, 0x09, 0x80]));
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('positional-struct');
    }
    // A trailing byte after a valid FRAME C -> decode (the reader's finish).
    const trailing = [...FRAME_C, 0xff];
    try {
      decodeDbRequest(bytes(trailing));
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('decode');
    }
    // Wrong slot: `execute` payload where `batch` carries a nil -> decode.
    expect(() => decodeDbRequest(bytes([0x81, 0x02, 0x83, 0x00, 0x04, 0x01, 0xa3, 0x64, 0x62, 0x30, 0x02, 0xc0])))
      .toThrowError(WireStrictError);
  });
});
