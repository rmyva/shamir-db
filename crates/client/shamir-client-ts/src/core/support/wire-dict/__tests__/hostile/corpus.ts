/**
 * Shared corpus loader for the hostile-input property tests.
 *
 * Reads the SAME shared `numeric_vectors.json` the way `../vectors.test.ts`
 * reads it (one path level deeper) and exposes the accept seeds plus small
 * byte/hex helpers. No hex literal is ever typed by hand here: every seed is
 * read from the JSON or produced by `WireWriter`.
 */

import { readFileSync } from 'node:fs';

import { StrictReader } from '../../primitives/reader.js';
import { WireWriter } from '../../primitives/writer.js';

/** One record of `numeric_vectors.json` (same shape as `vectors.test.ts`). */
export interface VectorRecord {
  readonly name: string;
  readonly family: string;
  readonly type: string;
  readonly kind: 'accept' | 'reject';
  readonly hex: string;
  readonly error?: string;
  readonly variant?: string;
  readonly nilForm?: boolean;
}

const vectors = JSON.parse(readFileSync(new URL(
  '../../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
), 'utf8')) as readonly VectorRecord[];

/** Accept vectors of the shared corpus (the hostile seeds). */
export const accepts: readonly VectorRecord[] = vectors.filter((vector) => vector.kind === 'accept');

/** Total corpus size (fixture sanity assertion target). */
export const corpusSize: number = vectors.length;

/** Parse a lowercase, space-free hex string into bytes; throws on malformed input. */
export function bytesOfHex(hex: string): Uint8Array {
  if (hex.length === 0 || hex.length % 2 !== 0 || !/^[0-9a-f]*$/.test(hex)) {
    throw new Error(`malformed vector hex "${hex}"`);
  }
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i += 1) {
    out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

/** Lowercase compact hex of `bytes` (used for round-trip comparisons). */
export function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes)
    .map((byte) => byte.toString(16).padStart(2, '0'))
    .join('');
}

/** Generic decode + re-encode of an accept seed (canonical round trip). */
export function reEncode(bytes: Uint8Array): Uint8Array {
  const reader = new StrictReader(bytes);
  const value = reader.readValue();
  reader.finish();
  const writer = new WireWriter();
  writer.writeValue(value);
  return writer.finish();
}

/** Bound at which substitution switches from per-offset to stride stepping. */
export const FULL_OFFSET_LIMIT = 512;

/**
 * Offset step for substitutions on a seed of `length` bytes: 1 up to 512
 * bytes, then a stride that keeps roughly one case per byte per pattern over
 * longer seeds.
 */
export function substitutionStride(length: number): number {
  return length <= FULL_OFFSET_LIMIT ? 1 : Math.ceil(length / FULL_OFFSET_LIMIT);
}

/**
 * An encoder-derived seed longer than 512 bytes (the shared JSON has none),
 * so the stride path is exercised on a real seed: a >512-byte bin produced by
 * the codec's own `WireWriter`.
 */
export function longEncoderSeed(): Uint8Array {
  const payload = new Uint8Array(600);
  for (let i = 0; i < payload.length; i += 1) {
    payload[i] = i & 0xff;
  }
  const writer = new WireWriter();
  writer.writeBin(payload);
  return writer.finish();
}
