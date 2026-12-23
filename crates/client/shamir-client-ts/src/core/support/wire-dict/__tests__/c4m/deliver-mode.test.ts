/**
 * Round C4m (task #2030) `DeliverMode` oracles, byte-exact against the REAL
 * Rust goldens of `crates/query/shamir-query-types/src/wire/codec/tests/
 * derive/converted/roots_side/write_ops/deliver_mode_tests.rs`:
 * `deliver_mode_variants_have_exact_numeric_bytes` 81-133 (bare unit ids;
 * Batch = `81 02 81 00` + the 80-byte execute FRAME C batch), the derived
 * decode classes 144-171, `deliver_mode_call_has_exact_numeric_and_named_
 * bytes` 182-283 (CALL_NUMERIC 13 B, CALL_HOLE 7 B, CALL_PARAMS_NUMERIC
 * 18 B) and `deliver_mode_call_rejects_malformed_payloads_with_typed_
 * errors` 285-325.
 */

import { describe, expect, it } from 'vitest';

import { WireStrictError } from '../../primitives/errors.js';
import { sliceDepthBudget, readSliceValue, writeSliceValue } from '../../root/nested.js';
import { StrictReader } from '../../primitives/reader.js';
import { WireWriter } from '../../primitives/writer.js';

/** deliver_mode_tests.rs EXECUTE_FRAME_C_BATCH (80 B) — byte-identical to
 * the shared `numeric_vectors.json` `delivermode-batch` tail. */
const FRAME_C_BATCH = [
  0x85, 0x00, 0x00, 0x02, 0xc2, 0x07, 0x81, 0x00, 0x83, 0x00, 0x81, 0x00,
  0x82, 0x00, 0xa5, 0x75, 0x73, 0x65, 0x72, 0x73, 0x01, 0x82, 0x00, 0x91, 0x00, 0x01, 0xc2,
  0x01, 0xc3, 0x03,
  0x81, 0x09, 0x81, 0x00, 0x91, 0x15,
  0x08, 0xc2, 0x0a,
  0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05,
  0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08, 0xce, 0x00,
  0x01, 0x86, 0xa0, 0x09, 0xce, 0x00, 0x0f, 0x42, 0x40,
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

function expectKind(array: readonly number[], type: string, kind: string): void {
  try {
    readSlice(array, type);
    expect.unreachable();
  } catch (error) {
    expect((error as WireStrictError).kind).toBe(kind);
  }
}

describe('round C4m: DeliverMode', () => {
  it('the unit variants are the bare declaration ids 0/1 in both directions', () => {
    expect(writeSlice('DeliverMode', 'records')).toBe('00');
    expect(writeSlice('DeliverMode', 'keys')).toBe('01');
    expect(readSlice([0x00], 'DeliverMode')).toBe('records');
    expect(readSlice([0x01], 'DeliverMode')).toBe('keys');
  });

  it('DeliverMode::Batch (93 B) round trips the copied FRAME C subframe exactly', () => {
    const frame = [0x81, 0x02, 0x81, 0x00, ...FRAME_C_BATCH];
    expect(frame.length).toBe(84);
    expect(FRAME_C_BATCH.length).toBe(80);
    const value = readSlice(frame, 'DeliverMode') as Record<string, unknown>;
    expect(value['variant']).toBe('batch');
    const sub = value['0'] as Record<string, unknown>;
    expect(sub['bind']).toEqual({});
    expect(writeSlice('DeliverMode', value)).toBe(hexOf(bytes(frame)));
  });

  it('DeliverMode::Call pins CALL_NUMERIC, CALL_HOLE and CALL_PARAMS_NUMERIC exactly', () => {
    // CALL_NUMERIC 13 B (plain call, empty params hole, default repo written).
    const callNumeric = [0x81, 0x03, 0x82, 0x00, 0xa2, 0x66, 0x6e, 0x02, 0xa4, 0x6d, 0x61, 0x69, 0x6e];
    expect(callNumeric.length).toBe(13);
    const call = readSlice(callNumeric, 'DeliverMode') as Record<string, unknown>;
    expect(call['variant']).toBe('call');
    expect((call['0'] as Record<string, unknown>)['call']).toBe('fn');
    expect(writeSlice('DeliverMode', call)).toBe(hexOf(bytes(callNumeric)));
    // CALL_HOLE 7 B: decodes to the SAME value, re-encodes as CALL_NUMERIC.
    const callHole = [0x81, 0x03, 0x81, 0x00, 0xa2, 0x66, 0x6e];
    expect(callHole.length).toBe(7);
    const holeValue = readSlice(callHole, 'DeliverMode') as Record<string, unknown>;
    expect((holeValue['0'] as Record<string, unknown>)['repo']).toBe('main');
    expect(writeSlice('DeliverMode', holeValue)).toBe(hexOf(bytes(callNumeric)));
    // CALL_PARAMS_NUMERIC 18 B: params = [FilterValue::Int(7)] = 91 81 02 07.
    const callParams = [
      0x81, 0x03, 0x83, 0x00, 0xa2, 0x66, 0x6e, 0x01, 0x91, 0x81, 0x02, 0x07, 0x02, 0xa4, 0x6d,
      0x61, 0x69, 0x6e,
    ];
    expect(callParams.length).toBe(18);
    const paramsValue = readSlice(callParams, 'DeliverMode') as Record<string, unknown>;
    expect((paramsValue['0'] as Record<string, unknown>)['params']).toEqual([{ variant: 'Int', value: 7 }]);
    expect(writeSlice('DeliverMode', paramsValue)).toBe(hexOf(bytes(callParams)));
  });

  it('refuses the derived decode-class frames of deliver_mode_tests.rs 144-171', () => {
    // String / signed identifiers -> invalid-identifier.
    expectKind([0x81, 0xa1, 0x78, 0xc0], 'DeliverMode', 'invalid-identifier');
    expectKind([0x81, 0xd0, 0x00, 0xc0], 'DeliverMode', 'invalid-identifier');
    // Unknown unsigned index 4, empty map, bare payload ids, second entry,
    // wrong payload type -> decode (the plain-Serde class set).
    expectKind([0x81, 0x04, 0xc0], 'DeliverMode', 'decode');
    expectKind([0x80], 'DeliverMode', 'decode');
    expectKind([0x02], 'DeliverMode', 'decode');
    expectKind([0x03], 'DeliverMode', 'decode');
    expectKind([0x82, 0x00, 0xc0, 0x01, 0xc0], 'DeliverMode', 'decode');
    expectKind([0x81, 0x02, 0xc0], 'DeliverMode', 'decode');
  });

  it('refuses the malformed Call payloads of deliver_mode_tests.rs 285-325', () => {
    // Undeclared CallOp member id 3 (deny_unknown_fields) -> decode.
    expectKind(
      [0x81, 0x03, 0x84, 0x00, 0xa2, 0x66, 0x6e, 0x01, 0x90, 0x02, 0xa4, 0x6d, 0x61, 0x69, 0x6e, 0x03, 0x00],
      'DeliverMode',
      'decode',
    );
    // Wrong member type (integer where the `call` string lives) -> decode.
    expectKind([0x81, 0x03, 0x82, 0x00, 0x07, 0x02, 0xa4, 0x6d, 0x61, 0x69, 0x6e], 'DeliverMode', 'decode');
    // Scalar payload / nil payload where the CallOp struct map lives -> decode.
    expectKind([0x81, 0x03, 0x07], 'DeliverMode', 'decode');
    expectKind([0x81, 0x03, 0xc0], 'DeliverMode', 'decode');
    // Positional payload array -> positional-struct.
    expectKind([0x81, 0x03, 0x92, 0xa2, 0x66, 0x6e, 0xa4, 0x6d, 0x61, 0x69, 0x6e], 'DeliverMode', 'positional-struct');
  });
});
