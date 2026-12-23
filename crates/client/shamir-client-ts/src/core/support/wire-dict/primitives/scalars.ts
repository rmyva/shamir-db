/**
 * Canonical scalar writer for the declared wire dictionary numeric types.
 *
 * `writeScalar(writer, type, value)` normalizes by the DECLARED type, then
 * writes with the shortest-marker rules of `WireWriter` (item 2). It is the
 * early oracle of the design (section 3.6): integer-width byte parity with the
 * Rust serializer.
 *
 * Rules:
 * - a `u64` field holding 5 is the single byte `0x05`; an `i64` holding -1 is
 *   the single byte `0xff`;
 * - an `f64` is ALWAYS the nine-byte float64 form, even for a whole number;
 * - a `number` for an integer type must be a safe integer; a value beyond the
 *   safe-integer range must be passed as `bigint`;
 * - a `bigint` is accepted for every integer type within its declared range;
 * - the declared type's range is enforced;
 * - a wrong JavaScript type (a string where a number is needed, a `number`
 *   where a `boolean` is needed, …) is a `TypeError`; an out-of-range value is
 *   a `RangeError`. Nothing is coerced silently.
 */

import type { WireWriter } from './writer.js';

/** The declared scalar types of the wire dictionary. */
export type ScalarType =
  | 'u8'
  | 'u16'
  | 'u32'
  | 'u64'
  | 'i8'
  | 'i16'
  | 'i32'
  | 'i64'
  | 'f32'
  | 'f64'
  | 'bool';

/** Declared range of every integer scalar type, as bigint bounds. */
const INT_RANGES: ReadonlyMap<Exclude<ScalarType, 'f32' | 'f64' | 'bool'>, readonly [bigint, bigint]> =
  new Map<Exclude<ScalarType, 'f32' | 'f64' | 'bool'>, readonly [bigint, bigint]>([
    ['u8', [0n, 0xffn]],
    ['u16', [0n, 0xffffn]],
    ['u32', [0n, 0xffff_ffffn]],
    ['u64', [0n, 0xffff_ffff_ffff_ffffn]],
    ['i8', [-0x80n, 0x7fn]],
    ['i16', [-0x8000n, 0x7fffn]],
    ['i32', [-0x8000_0000n, 0x7fff_ffffn]],
    ['i64', [-0x8000_0000_0000_0000n, 0x7fff_ffff_ffff_ffffn]],
  ]);

/**
 * Write one scalar with the canonical encoding of its DECLARED type.
 *
 * Integer types accept a safe `number` or a `bigint` within the declared
 * range; unsigned types use `WireWriter.writeUnsigned` and signed types use
 * `WireWriter.writeSigned`, both with the shortest marker. `f32` and `f64`
 * require a finite `number` and use the explicit float writers (`0xca`+4 /
 * `0xcb`+8 bytes). `bool` requires an exact `boolean`.
 */
export function writeScalar(writer: WireWriter, type: ScalarType, value: number | bigint | boolean): void {
  if (type === 'bool') {
    if (typeof value !== 'boolean') {
      throw new TypeError(`scalar type bool requires an exact boolean, got ${describe(value)}`);
    }
    writer.writeBool(value);
    return;
  }
  if (type === 'f64') {
    writer.writeF64(requireFiniteNumber(value, 'f64'));
    return;
  }
  if (type === 'f32') {
    writer.writeF32(requireFiniteNumber(value, 'f32'));
    return;
  }
  const range = INT_RANGES.get(type);
  if (range === undefined) {
    throw new TypeError(`unknown scalar type: ${String(type)}`);
  }
  const [min, max] = range;
  let normalized: bigint;
  if (typeof value === 'number') {
    if (!Number.isInteger(value)) {
      throw new TypeError(`scalar type ${type} requires an integer, got ${value}`);
    }
    if (value > Number.MAX_SAFE_INTEGER || value < Number.MIN_SAFE_INTEGER) {
      throw new RangeError(
        `scalar type ${type} value beyond the safe-integer range must be passed as bigint, got ${value}`,
      );
    }
    normalized = BigInt(value);
  } else if (typeof value === 'bigint') {
    normalized = value;
  } else {
    throw new TypeError(`scalar type ${type} requires a number or bigint, got ${describe(value)}`);
  }
  if (normalized < min || normalized > max) {
    throw new RangeError(`scalar type ${type} value out of range [${min}, ${max}]: ${normalized}`);
  }
  if (type === 'u8' || type === 'u16' || type === 'u32' || type === 'u64') {
    writer.writeUnsigned(normalized);
  } else {
    writer.writeSigned(normalized);
  }
}

/** Reject non-number or non-finite input for the float types. */
function requireFiniteNumber(value: number | bigint | boolean, label: string): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) {
    throw new TypeError(`scalar type ${label} requires a finite number, got ${describe(value)}`);
  }
  return value;
}

/** Human-readable type name for error messages (no coercion). */
function describe(value: number | bigint | boolean): string {
  return typeof value;
}
