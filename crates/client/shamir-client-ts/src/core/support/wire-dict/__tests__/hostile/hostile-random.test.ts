/**
 * Hostile properties 5+6: N deterministic pseudo-random byte strings (fixed
 * xorshift seed, calibrated to add roughly 5 seconds to the unit run), and
 * canonical accept-vector round trips through the generic parser.
 */

import { describe, expect, it } from 'vitest';

import { accepts, bytesOfHex, hexOf, reEncode } from './corpus.js';
import {
  CASE_TIME_BUDGET_MS,
  XorShift128,
  hexCapped,
  metaAt,
  runHostileCase,
  withByteAt,
} from './prng.js';

/** Shared diagnostic line with n/a offset/byte for whole-vector round trips. */
function roundTripDiagnostic(name: string, bytes: Uint8Array): string {
  return `case=${name} offset=n/a byte=n/a hex=[${hexCapped(bytes)}]`;
}

/**
 * Random-case count: ~24k tiny decodes plus the mutation suites of the
 * sibling files land the new folder at about 5 added seconds in CI.
 */
const RANDOM_CASE_COUNT = 24_000;

/** Random case kinds, each biased to produce near-decodable frames. */
function randomBytes(rng: XorShift128, index: number): { bytes: Uint8Array; seedName: string } {
  const kind = index % 4;
  if (kind === 0) {
    // Pure random garbage of a small random length.
    const length = 1 + rng.nextBelow(64);
    const bytes = new Uint8Array(length);
    for (let i = 0; i < length; i += 1) {
      bytes[i] = rng.nextByte();
    }
    return { bytes, seedName: `random-garbage-${index}` };
  }
  // A real accept seed with 1..8 random bytes appended, prepended, spliced
  // or truncation-replaced, keeping the corpus flowing through the parser.
  const vector = accepts[rng.nextBelow(accepts.length)]!;
  const seed = bytesOfHex(vector.hex);
  const extra = 1 + rng.nextBelow(8);
  const filler = new Uint8Array(extra);
  for (let i = 0; i < extra; i += 1) {
    filler[i] = rng.nextByte();
  }
  if (kind === 1) {
    const bytes = new Uint8Array(seed.length + extra);
    bytes.set(seed, 0);
    bytes.set(filler, seed.length);
    return { bytes, seedName: `${vector.name}#random-append-${index}` };
  }
  if (kind === 2) {
    const bytes = new Uint8Array(seed.length + extra);
    bytes.set(filler, 0);
    bytes.set(seed, extra);
    return { bytes, seedName: `${vector.name}#random-prepend-${index}` };
  }
  const offset = rng.nextBelow(seed.length);
  const bytes = withByteAt(seed, offset, rng.nextByte());
  return { bytes, seedName: `${vector.name}#random-replace-${index}@${offset}` };
}

describe('hostile: deterministic random byte strings', () => {
  it(`decodes ${RANDOM_CASE_COUNT} fixed-seed random frames as value or typed error`, () => {
    const rng = new XorShift128(0xfeedbeef);
    const failures: string[] = [];
    for (let index = 0; index < RANDOM_CASE_COUNT; index += 1) {
      const { bytes, seedName } = randomBytes(rng, index);
      try {
        runHostileCase(bytes, metaAt(seedName, undefined, bytes[0]));
      } catch (error) {
        failures.push(error instanceof Error ? error.message : String(error));
      }
    }
    expect(failures, `${RANDOM_CASE_COUNT} random cases`).toEqual([]);
  });
});

describe('hostile: canonical accept-vector round trips', () => {
  it('every accept vector decodes through the generic reader and re-encodes to its exact hex', () => {
    const failures: string[] = [];
    for (const vector of accepts) {
      const bytes = bytesOfHex(vector.hex);
      // The measured path is decode + re-encode, bounded per vector.
      const started = Date.now();
      try {
        const actual = hexOf(reEncode(bytes));
        const elapsed = Date.now() - started;
        expect(
          elapsed,
          `${vector.name}: decode+encode round trip took ${elapsed}ms, over the ` +
            `${CASE_TIME_BUDGET_MS}ms budget; ${roundTripDiagnostic(vector.name, bytes)}`,
        ).toBeLessThan(CASE_TIME_BUDGET_MS);
        if (actual !== vector.hex) {
          failures.push(
            `${vector.name}: expected ${vector.hex}, re-encoded ${actual}; ` +
              roundTripDiagnostic(vector.name, bytes),
          );
        }
      } catch (error) {
        failures.push(
          `${vector.name}: ${String(error)}; ` + roundTripDiagnostic(vector.name, bytes),
        );
      }
    }
    expect(failures, `${accepts.length} accept round trips`).toEqual([]);
  });

});
