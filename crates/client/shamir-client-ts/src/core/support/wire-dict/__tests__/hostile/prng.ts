/**
 * Test-only deterministic PRNG for the hostile-input property tests.
 *
 * xorshift128 (32-bit lanes, Marsaglia), seeded from fixed constants: the
 * whole hostile corpus is reproducible run to run. No new package, test
 * folder only. Also hosts the shared case harness: the typed-error/value
 * assertion, the per-case time bound and the failure-message format.
 */

import { WireStrictError, type WireStrictErrorKind } from '../../primitives/errors.js';
import { StrictReader, type WireValue } from '../../primitives/reader.js';

/** Per-case wall-clock budget: any case above this fails with its name. */
export const CASE_TIME_BUDGET_MS = 2_000;

/**
 * All five declared runtime values of `WireStrictError.kind`. A thrown typed
 * error whose kind is not exactly one of these is a contract violation.
 */
export const WIRE_STRICT_ERROR_KINDS: readonly WireStrictErrorKind[] = [
  'decode',
  'invalid-identifier',
  'multiple-entries',
  'invalid-shape',
  'positional-struct',
];

/** Failure-message hex cap in bytes. */
export const HEX_CAP_BYTES = 128;

/** Deterministic 32-bit xorshift128 generator with a fixed seed. */
export class XorShift128 {
  private x: number;
  private y: number;
  private z: number;
  private w: number;

  constructor(seed = 0x1a2b3c4d) {
    // SplitMix32-style warmup so any fixed seed yields a well-mixed state.
    let s = seed | 0 || 1;
    const next = (): number => {
      s = (s + 0x9e3779b9) | 0;
      let t = s ^ (s >>> 16);
      t = Math.imul(t, 0x21f0aaad);
      t = t ^ (t >>> 15);
      t = Math.imul(t, 0x735a2d97);
      return (t ^ (t >>> 15)) | 0;
    };
    this.x = next();
    this.y = next();
    this.z = next();
    this.w = next();
  }

  /** Next raw unsigned 32-bit value. */
  nextU32(): number {
    const t = this.x ^ (this.x << 11);
    this.x = this.y;
    this.y = this.z;
    this.z = this.w;
    this.w = (this.w ^ (this.w >>> 19) ^ t ^ (t >>> 8)) >>> 0;
    return this.w;
  }

  /** Next value in [0, bound) (bound < 2^31). */
  nextBelow(bound: number): number {
    return this.nextU32() % bound;
  }

  /** Next byte. */
  nextByte(): number {
    return this.nextU32() & 0xff;
  }
}

/** Byte at `index` of `bytes`, or `undefined`. */
export function byteAt(bytes: Uint8Array, index: number): number | undefined {
  const byte = bytes[index];
  return byte === undefined ? undefined : byte;
}

/** Named single-byte mutation: copy `bytes` and replace the byte at `offset` with `value`. */
export function withByteAt(bytes: Uint8Array, offset: number, value: number): Uint8Array {
  const out = bytes.slice();
  out[offset] = value;
  return out;
}

/** Lowercase hex of `bytes`, capped at `capBytes` bytes with an ellipsis. */
export function hexCapped(bytes: Uint8Array, capBytes = 128): string {
  const shown = Math.min(bytes.length, capBytes);
  let out = '';
  for (let i = 0; i < shown; i += 1) {
    out += bytes[i]!.toString(16).padStart(2, '0');
    if (i + 1 < shown) out += ' ';
  }
  return shown < bytes.length ? `${out} ... (${bytes.length} bytes total)` : out;
}

/** Case identity carried into failure messages: name, mutated offset, byte. */
export interface CaseMeta {
  readonly name: string;
  readonly offset?: number;
  readonly byte?: number;
}

/** Case metadata for a derived (synthetic, not seed-mutated) input. */
export function meta(name: string): CaseMeta {
  return { name };
}

/** Case metadata for a mutation at one offset. */
export function metaAt(name: string, offset?: number, byte?: number): CaseMeta {
  return { name, offset, byte };
}

/**
 * Shared diagnostic suffix for every manual assertion failure: case name,
 * mutated offset, byte and capped input hex.
 */
export function diagnostic(meta: CaseMeta, bytes: Uint8Array | undefined): string {
  return (
    `case=${meta.name} offset=${meta.offset ?? 'n/a'} byte=${formatByte(meta.byte)} ` +
    `hex=[${hexCapped(bytes ?? new Uint8Array(0))}]`
  );
}

/** Build a failure `Error` carrying the shared diagnostic line. */
export function failWithMeta(meta: CaseMeta, bytes: Uint8Array | undefined, message: string): Error {
  return new Error(`${message}; ${diagnostic(meta, bytes)}`);
}

/**
 * Run one hostile case through the generic parser and assert the contract:
 * a value or `WireStrictError` (any kind), never another thrown value, never
 * `undefined` behaviour, and a per-case wall-clock bound of 2 seconds.
 * Returns the decoded value if the case was ACCEPTED, `undefined` otherwise.
 * Throws (vitest) with case name, offset, byte and capped hex on violation.
 */
export function runHostileCase(bytes: Uint8Array, meta: CaseMeta): unknown {
  const started = Date.now();
  let decoded: unknown;
  try {
    decoded = decodeGeneric(bytes);
  } catch (error) {
    checkElapsed(started, meta, bytes);
    if (!(error instanceof WireStrictError)) {
      throw failWithMeta(
        meta,
        bytes,
        `${meta.name}: expected WireStrictError, got ${describeThrown(error)}`,
      );
    }
    if (
      typeof error.kind !== 'string' ||
      !WIRE_STRICT_ERROR_KINDS.includes(error.kind)
    ) {
      throw failWithMeta(
        meta,
        bytes,
        `${meta.name}: WireStrictError.kind ${String(error.kind)} is not one of ` +
          `${WIRE_STRICT_ERROR_KINDS.join('|')}`,
      );
    }
    return undefined;
  }
  checkElapsed(started, meta, bytes);
  if (decoded === undefined) {
    throw failWithMeta(meta, bytes, `${meta.name}: decoder returned undefined`);
  }
  return decoded;
}

/** Shared decode path of the hostile suite: generic StrictReader value + finish. */
export function decodeGeneric(bytes: Uint8Array): unknown {
  const reader = new StrictReader(bytes);
  const value: WireValue = reader.readValue();
  reader.finish();
  return value;
}

function checkElapsed(started: number, meta: CaseMeta, bytes: Uint8Array): void {
  const elapsed = Date.now() - started;
  if (elapsed > CASE_TIME_BUDGET_MS) {
    throw failWithMeta(
      meta,
      bytes,
      `${meta.name}: case exceeded ${CASE_TIME_BUDGET_MS}ms (took ${elapsed}ms)`,
    );
  }
}

function describeThrown(error: unknown): string {
  if (error === undefined) return 'undefined';
  if (error === null) return 'null';
  if (error instanceof RangeError) return `RangeError: ${error.message}`;
  if (error instanceof Error) return `${error.name}: ${error.message}`;
  return typeof error === 'object' ? 'non-Error object' : String(error);
}

function formatByte(byte: number | undefined): string {
  return byte === undefined ? 'n/a' : `0x${byte.toString(16).padStart(2, '0')}`;
}
