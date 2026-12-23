/**
 * Round C4m (task #2030) `SubscribeOp` oracles, byte-exact against the REAL
 * Rust goldens of `crates/query/shamir-query-types/src/wire/codec/tests/
 * derive/converted/roots_side/write_ops/subscribe_op_tests.rs`:
 * `subscribe_op_exact_numeric_bytes_cover_defaults_and_holes` 53-143
 * (SOURCE_ALL/SOURCE_PUT/SOURCE_DELETE/SOURCE_FILTER, frames 17/19/17 B),
 * the defaults decode / canonical re-encode 145-174, the u64 width
 * boundaries 184-224 and the derived refusals 235-261.
 */

import { describe, expect, it } from 'vitest';

import { WireStrictError } from '../../primitives/errors.js';
import { sliceDepthBudget, readSliceValue, writeSliceValue } from '../../root/nested.js';
import { StrictReader } from '../../primitives/reader.js';
import { WireWriter } from '../../primitives/writer.js';

/** subscribe_op_tests.rs 18: source {table "users", events All} = 10 B. */
const SOURCE_ALL = [0x82, 0x00, 0xa5, 0x75, 0x73, 0x65, 0x72, 0x73, 0x02, 0x00];
const SOURCE_PUT = [0x82, 0x00, 0xa5, 0x75, 0x73, 0x65, 0x72, 0x73, 0x02, 0x01];
const SOURCE_DELETE = [0x82, 0x00, 0xa5, 0x75, 0x73, 0x65, 0x72, 0x73, 0x02, 0x02];
/** subscribe_op_tests.rs 30-34: the filter hole filled = 27 B (custom order
 * {0 table, 2 events, 4 filter}; filter rides FieldId 2, never a string). */
const SOURCE_FILTER = [
  0x83, 0x00, 0xa5, 0x75, 0x73, 0x65, 0x72, 0x73, 0x02, 0x00, 0x04, 0x81, 0x00, 0x82, 0x00, 0x91,
  0x02, 0x01, 0x81, 0x05, 0xa6, 0x61, 0x63, 0x74, 0x69, 0x76, 0x65,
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

describe('round C4m: SubscribeOp', () => {
  it('the minimal frame (17 B) round trips; deliver/initial decode their defaults', () => {
    const frame = [0x83, 0x00, 0x91, ...SOURCE_ALL, 0x01, 0x00, 0x02, 0xc2];
    expect(frame.length).toBe(17);
    const value = readSlice(frame, 'SubscribeOp') as Record<string, unknown>;
    expect(value['deliver']).toBe('records');
    expect(value['initial']).toBe(false);
    expect(value['from_version']).toBeNull();
    const sources = value['subscribe'] as readonly unknown[];
    expect(sources.length).toBe(1);
    expect(writeSlice('SubscribeOp', value)).toBe(hexOf(bytes(frame)));
  });

  it('the from_version hole fills to the 19-byte frame in both directions', () => {
    const frame = [0x84, 0x00, 0x91, ...SOURCE_ALL, 0x01, 0x00, 0x02, 0xc2, 0x03, 0x05];
    expect(frame.length).toBe(19);
    const value = readSlice(frame, 'SubscribeOp') as Record<string, unknown>;
    expect(value['from_version']).toBe(5);
    expect(writeSlice('SubscribeOp', value)).toBe(hexOf(bytes(frame)));
  });

  it('every EventMask variant and the filter hole round trip at the nested source', () => {
    const putFrame = [0x83, 0x00, 0x91, ...SOURCE_PUT, 0x01, 0x01, 0x02, 0xc3];
    const put = readSlice(putFrame, 'SubscribeOp') as Record<string, unknown>;
    expect(put['deliver']).toBe('keys');
    expect(put['initial']).toBe(true);
    expect(writeSlice('SubscribeOp', put)).toBe(hexOf(bytes(putFrame)));
    expect(SOURCE_DELETE.length).toBe(10);
    const deleted = readSlice(SOURCE_DELETE, 'SubscriptionSource') as Record<string, unknown>;
    expect(deleted['events']).toBe('delete');
    expect(writeSlice('SubscriptionSource', deleted)).toBe(hexOf(bytes(SOURCE_DELETE)));
    expect(SOURCE_FILTER.length).toBe(27);
    const filtered = readSlice(SOURCE_FILTER, 'SubscriptionSource') as Record<string, unknown>;
    expect(filtered['filter']).not.toBeNull();
    expect(writeSlice('SubscriptionSource', filtered)).toBe(hexOf(bytes(SOURCE_FILTER)));
  });

  it('omitted defaults decode and re-encode canonically (subscribe_op_tests.rs 145-174)', () => {
    const input = [0x81, 0x00, 0x91, ...SOURCE_ALL];
    expect(input.length).toBe(13);
    const decoded = readSlice(input, 'SubscribeOp') as Record<string, unknown>;
    expect(decoded['deliver']).toBe('records');
    expect(decoded['initial']).toBe(false);
    expect(decoded['from_version']).toBeNull();
    // The canonical re-encode ALWAYS writes deliver/initial (no skip attr).
    const canonical = [0x83, 0x00, 0x91, ...SOURCE_ALL, 0x01, 0x00, 0x02, 0xc2];
    expect(canonical.length).toBe(17);
    expect(writeSlice('SubscribeOp', decoded)).toBe(hexOf(bytes(canonical)));
  });

  it('covers the from_version u64 width boundaries (subscribe_op_tests.rs 184-224)', () => {
    const cases: readonly (readonly [number | bigint, readonly number[]])[] = [
      [0, [0x00]],
      [127, [0x7f]],
      [128, [0xcc, 0x80]],
      [255, [0xcc, 0xff]],
      [256, [0xcd, 0x01, 0x00]],
      [65535, [0xcd, 0xff, 0xff]],
      [65536, [0xce, 0x00, 0x01, 0x00, 0x00]],
      [4294967295, [0xce, 0xff, 0xff, 0xff, 0xff]],
      // 2^32 fits Number.MAX_SAFE_INTEGER: the shared normalizeInt narrowing
      // (root/common.ts) returns it as a `number`, like every safe u64; only
      // values past the safe range stay `bigint`.
      [4294967296, [0xcf, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00]],
      [0xffff_ffff_ffff_ffffn, [0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]],
    ];
    expect(cases.length).toBe(10);
    for (const [version, encoding] of cases) {
      const frame = [0x84, 0x00, 0x91, ...SOURCE_ALL, 0x01, 0x00, 0x02, 0xc2, 0x03, ...encoding];
      const value = readSlice(frame, 'SubscribeOp') as Record<string, unknown>;
      expect(value['from_version']).toBe(version);
      expect(writeSlice('SubscribeOp', value)).toBe(hexOf(bytes(frame)));
    }
  });

  it('refuses the derived decode-class frames of subscribe_op_tests.rs 235-261', () => {
    // Undeclared member id 4 after the complete subscribe vector -> decode.
    expectKind([0x82, 0x00, 0x91, ...SOURCE_ALL, 0x04, 0xc0], 'SubscribeOp', 'decode');
    // Wrong member type: string where from_version u64 lives -> decode.
    expectKind([0x82, 0x00, 0x91, ...SOURCE_ALL, 0x03, 0xa1, 0x78], 'SubscribeOp', 'decode');
    // Trailing bytes -> decode; scalar at the struct site -> decode.
    expectKind([0x83, 0x00, 0x91, ...SOURCE_ALL, 0x01, 0x00, 0x02, 0xc2, 0xff], 'SubscribeOp', 'decode');
    expectKind([0xc0], 'SubscribeOp', 'decode');
  });
});
