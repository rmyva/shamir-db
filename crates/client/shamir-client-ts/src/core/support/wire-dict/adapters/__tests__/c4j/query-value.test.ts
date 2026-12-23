/**
 * Round C4j (task #2137) adapter controls: the `QueryValue` and
 * `InsertedRecord` data-terminal adapters, exercised directly through the
 * closed registry (the same shape as `adapters/__tests__/c4hi/
 * byte-buf.test.ts`). Every byte literal is an exact Rust oracle golden
 * (`inserted_record_tests.rs` lines 28/45/54, `set_op_tests.rs` SET_PLAIN
 * lines 17-19, `execute_oracle_tests.rs` line 511).
 */

import { describe, expect, it } from 'vitest';

import { INSERTED_RECORD_ADAPTER, QUERY_VALUE_ADAPTER } from '../../../adapters/index.js';
import { isSliceAdapter } from '../../../root/nested.js';
import { StrictReader } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';

const BUDGET = 8;

function bytesOfHex(hex: string): Uint8Array {
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i += 1) {
    out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes)
    .map((byte) => byte.toString(16).padStart(2, '0'))
    .join('');
}

function roundTrip(adapter: { read(r: StrictReader, b: number): unknown; write(w: WireWriter, v: unknown, b: number): void }, hex: string): string {
  const reader = new StrictReader(bytesOfHex(hex));
  const decoded = adapter.read(reader, BUDGET);
  expect(reader.remaining()).toBe(0);
  const writer = new WireWriter();
  adapter.write(writer, decoded, BUDGET);
  return hexOf(writer.finish());
}

describe('round C4j: the QueryValue data-terminal adapter', () => {
  it('is a registered SLICE_ADAPTERS member', () => {
    expect(isSliceAdapter('QueryValue')).toBe(true);
    expect(isSliceAdapter('InsertedRecord')).toBe(true);
    expect(QUERY_VALUE_ADAPTER.typeName).toBe('QueryValue');
    expect(INSERTED_RECORD_ADAPTER.typeName).toBe('InsertedRecord');
  });

  it('round trips the oracle golden literals byte for byte', () => {
    // Null = c0 (execute_oracle_tests.rs line 511); Int(1) = 01
    // (inserted_record_tests.rs line 45); "k" = a16b and {"qty":1} =
    // 81 a3 "qty" 01 (set_op_tests.rs SET_PLAIN slots, lines 17-19).
    // Second recount of the map frame: 7 bytes = 14 hex digits, even.
    expect(roundTrip(QUERY_VALUE_ADAPTER, 'c0')).toBe('c0');
    expect(roundTrip(QUERY_VALUE_ADAPTER, '01')).toBe('01');
    expect(roundTrip(QUERY_VALUE_ADAPTER, 'a16b')).toBe('a16b');
    expect(roundTrip(QUERY_VALUE_ADAPTER, '81a371747901')).toBe('81a371747901');
  });

  it('keeps bin, bool, f64, list and nested-map forms', () => {
    // Bin `Bin([10, 11])` = c4 02 0a 0b, true c3, `F64(1.5)` = cb + 1.5,
    // `List([1, 2])` = 92 01 02 and the nested map 81 a1 "m" 81 a1 "n" 01 —
    // every form value.rs serialize (lines 60-95) emits. The bin and f64
    // bytes are the canonical rmp forms of `serialize_bytes` / `serialize_f64`
    // (value.rs lines 73 / 69, `visit_bytes` / `visit_f64` 201-216); their
    // exactness is enforced by the shared JSON vectors
    // `query-value-bin-010203` / `query-value-f64-1-5`, which the Rust
    // vector test dispatches through the REAL `Value::to_bytes` encoder.
    // Recount of the nested frame: 81 61 6d 81 61 6e 01 = 7 bytes; second
    // recount: 14 hex digits, even.
    expect(roundTrip(QUERY_VALUE_ADAPTER, 'c4020a0b')).toBe('c4020a0b');
    expect(roundTrip(QUERY_VALUE_ADAPTER, 'c3')).toBe('c3');
    expect(roundTrip(QUERY_VALUE_ADAPTER, 'cb3ff8000000000000')).toBe('cb3ff8000000000000');
    expect(roundTrip(QUERY_VALUE_ADAPTER, '920102')).toBe('920102');
    expect(roundTrip(QUERY_VALUE_ADAPTER, '81a16d81a16e01')).toBe('81a16d81a16e01');
  });

  it('accepts the D1 parity forms with canonical re-encode (query_value_parity_tests.rs)', () => {
    // D1 decoder parity (query_value_parity_tests.rs
    // query_value_decodes_f32_marker_as_f64): an f32 marker widens to F64;
    // the encoder never emits f32, so the canonical re-encode is the cb
    // float64 (f32 1.0 -> cb 3f f0 00 00 00 00 00 00).
    expect(roundTrip(QUERY_VALUE_ADAPTER, 'ca3f800000')).toBe('cb3ff0000000000000');
    // D1 decoder parity (query_value_parity_tests.rs
    // query_value_accepts_bin_marker_as_map_key): a valid-UTF-8 bin map key
    // becomes the string key; the encoder writes keys as strings, so
    // {bin([0x01]): 1} re-encodes canonically as 81 a1 01 01.
    expect(roundTrip(QUERY_VALUE_ADAPTER, '81c4010101')).toBe('81a10101');
  });

  it('rejects the out-of-contract forms as decode', () => {
    // ext d4 00 01 (no visit_ext) and integer map key 81 00 01 (Key =
    // String, value.rs 165-318) stay rejects, as is invalid UTF-8 in a bin
    // map key (query_value_parity_tests.rs query_value_accepts_bin_marker_
    // as_map_key, line 55).
    for (const hex of ['d40001', '810001', '81c402fffe07']) {
      expect(() => roundTrip(QUERY_VALUE_ADAPTER, hex), hex).toThrowError(expect.objectContaining({ kind: 'decode' }));
    }
  });
});

describe('round C4j: the InsertedRecord data-terminal adapter', () => {
  // Rust `ops/write/inserted_record.rs`: BOTH `Serialize` and `Deserialize`
  // always return `Err(custom("InsertedRecord requires numeric wire
  // encoding"))` — the numeric wire
  // has NO InsertedRecord form, so every read AND write is the `decode`
  // class. The shared JSON rows `insertedrecord-map` / `insertedrecord-scalar`
  // pin the refusal.
  it('refuses every former golden frame with the decode class (wire mode)', () => {
    for (const hex of ['82a16101a16202', '01', '81a2247801']) {
      const reader = new StrictReader(bytesOfHex(hex));
      expect(() => INSERTED_RECORD_ADAPTER.read(reader, BUDGET), hex).toThrowError(
        expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }),
      );
    }
  });

  it('refuses the named-form encode with the decode class (wire mode)', () => {
    const writer = new WireWriter();
    expect(() => INSERTED_RECORD_ADAPTER.write(writer, {
      entries: [{ key: 'b', value: 2 }, { key: 'a', value: 1 }],
    }, BUDGET)).toThrowError(
      expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }),
    );
  });
});
