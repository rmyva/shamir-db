/**
 * Hostile property 4: nesting beyond the decoder's depth bound (SKIP path).
 *
 * The skip path is iterative and bounds container depth at `MAX_SKIP_DEPTH`
 * (256) in `primitives/reader.ts`; nesting deeper than that must be a typed
 * `decode` error, not unbounded work. The strict READ path bounds are covered
 * by the sibling `hostile-read-depth.test.ts`. Frames are built around real
 * accept seeds and encoder output, never hand-typed hex.
 */

import { describe, expect, it } from 'vitest';

import { MAX_SKIP_DEPTH, StrictReader, type WireValue } from '../../primitives/reader.js';
import { WireStrictError } from '../../primitives/errors.js';
import { WireWriter } from '../../primitives/writer.js';
import { accepts, bytesOfHex } from './corpus.js';
import { CASE_TIME_BUDGET_MS, decodeGeneric, diagnostic, hexCapped, meta, metaAt, runHostileCase } from './prng.js';

/**
 * fixarray(1) header bytes exactly as `WireWriter.writeArrayHeader(1)` emits
 * them — never hand-typed; only its first byte is replicated per level.
 */
const FIXARRAY1_HEADER: Uint8Array = (() => {
  const writer = new WireWriter();
  writer.writeArrayHeader(1);
  return writer.finish();
})();

/** A raw byte builder for deep nesting without re-encoding the whole tree. */
function nestedFixarrayBytes(levels: number, leaf: Uint8Array): Uint8Array {
  const headerByte = FIXARRAY1_HEADER[0]!;
  const out = new Uint8Array(levels + leaf.length);
  for (let i = 0; i < levels; i += 1) {
    out[i] = headerByte;
  }
  out.set(leaf, levels);
  return out;
}

/** Writer-derived unsigned-1 leaf (never hand-typed hex). */
const LEAF_UNSIGNED_1: Uint8Array = (() => {
  const writer = new WireWriter();
  writer.writeUnsigned(1);
  return writer.finish();
})();

/** Writer-derived `false` leaf (never hand-typed hex). */
const LEAF_BOOL_FALSE: Uint8Array = (() => {
  const writer = new WireWriter();
  writer.writeBool(false);
  return writer.finish();
})();

describe('hostile: nesting beyond the decoder depth bound (skip path)', () => {
  it(`skip path: direct skipValue over ${MAX_SKIP_DEPTH}+1 levels is a typed decode error`, () => {
    const deep = nestedFixarrayBytes(MAX_SKIP_DEPTH + 1, LEAF_UNSIGNED_1);
    const caseMeta = metaAt(`skip-depth-${MAX_SKIP_DEPTH + 1}`, 0, deep[0]);
    const started = Date.now();
    let typed: unknown;
    try {
      new StrictReader(deep).skipValue();
    } catch (error) {
      typed = error;
    }
    expect(
      Date.now() - started,
      `direct skipValue depth case exceeded budget; ${diagnostic(caseMeta, deep)}`,
    ).toBeLessThan(CASE_TIME_BUDGET_MS);
    expect(
      typed instanceof WireStrictError,
      `direct skipValue past MAX_SKIP_DEPTH must throw WireStrictError; ${diagnostic(caseMeta, deep)}`,
    ).toBe(true);
    expect(
      (typed as WireStrictError).kind,
      `expected kind decode; ${diagnostic(caseMeta, deep)}`,
    ).toBe('decode');
  });

  it(`skip path: exactly ${MAX_SKIP_DEPTH} levels terminates inside the budget`, () => {
    const atBound = nestedFixarrayBytes(MAX_SKIP_DEPTH, LEAF_UNSIGNED_1);
    const caseMeta = meta(`read-depth-${MAX_SKIP_DEPTH}-at-bound`);
    const reader = new StrictReader(atBound);
    const started = Date.now();
    reader.skipValue();
    expect(
      Date.now() - started,
      `at-bound skipValue exceeded budget; ${diagnostic(caseMeta, atBound)}`,
    ).toBeLessThan(CASE_TIME_BUDGET_MS);
    // The strict read path stays value-or-typed-error at the same bytes.
    runHostileCase(atBound, caseMeta);
  });

  it('skip path: nesting well beyond the bound through REAL accept seeds stays typed', () => {
    // Every accept seed wrapped in > bound array levels, built once as raw
    // bytes around the seed, then fed DIRECTLY to skipValue (never the
    // unbounded generic readValue recursion, which would hit RangeError
    // before the skip bound is exercised).
    const failures: string[] = [];
    let cases = 0;
    let lastDeep: Uint8Array | undefined;
    for (const vector of accepts) {
      const seed = bytesOfHex(vector.hex);
      const deep = nestedFixarrayBytes(MAX_SKIP_DEPTH + 2, seed);
      cases += 1;
      lastDeep = deep;
      const caseMeta = metaAt(`${vector.name}#skip-depth-wrap`, 0, deep[0]);
      const started = Date.now();
      let thrown: unknown;
      let accepted = false;
      try {
        new StrictReader(deep).skipValue();
        accepted = true;
      } catch (error) {
        thrown = error;
      }
      // The budget assertion must run on BOTH the success and the throw path
      // before any `continue`, so a slow case is never silently skipped.
      expect(
        Date.now() - started,
        `${vector.name}#skip-depth-wrap: skipValue depth case exceeded budget; ` +
          diagnostic(caseMeta, deep),
      ).toBeLessThan(CASE_TIME_BUDGET_MS);
      if (accepted) {
        failures.push(
          `${vector.name}#skip-depth-wrap: skipValue ACCEPTED bytes beyond the bound; ` +
            diagnostic(caseMeta, deep),
        );
        continue;
      }
      if (!(thrown instanceof WireStrictError)) {
        failures.push(
          `${vector.name}#skip-depth-wrap: expected WireStrictError, got ${String(thrown)}; ` +
            diagnostic(caseMeta, deep),
        );
        continue;
      }
      if (thrown.kind !== 'decode') {
        failures.push(
          `${vector.name}#skip-depth-wrap: expected kind decode, got ${String(thrown.kind)}; ` +
            diagnostic(caseMeta, deep),
        );
      }
    }
    const lastCase = accepts.length > 0 ? `${accepts[accepts.length - 1]!.name}#skip-depth-wrap` : 'none';
    const lastByte =
      lastDeep !== undefined ? `0x${lastDeep[0]!.toString(16).padStart(2, '0')}` : 'n/a';
    const lastHex = lastDeep !== undefined ? hexCapped(lastDeep) : '';
    expect(
      cases,
      `expected ${accepts.length} depth-wrapped seed cases, ran ${cases}; ` +
        `case=${lastCase} offset=0 byte=${lastByte} hex=[${lastHex}]`,
    ).toBe(accepts.length);
    expect(
      failures,
      `${cases} depth-wrapped seed cases; case=${lastCase} offset=0 byte=${lastByte} hex=[${lastHex}]`,
    ).toEqual([]);
  });

  it('read path: bounded deep nesting (1024 levels) terminates and stays typed', () => {
    const deep = nestedFixarrayBytes(1024, LEAF_BOOL_FALSE);
    const caseMeta = meta('read-value-depth-1024');
    const started = Date.now();
    runHostileCase(deep, caseMeta);
    expect(
      Date.now() - started,
      `1024-level read exceeded budget; ${diagnostic(caseMeta, deep)}`,
    ).toBeLessThan(CASE_TIME_BUDGET_MS);
  });

  it('writer path: a genuinely nested encoder tree round the depth bound is typed', () => {
    // Real encoder output: wrap the seed in writer-produced fixarray(1)
    // frames, re-encoding the tree each level.
    const seed = bytesOfHex(accepts[0]!.hex);
    let wrapped = seed;
    for (let i = 0; i < 8; i += 1) {
      const writer = new WireWriter();
      writer.writeArrayHeader(1);
      writer.writeValue(decodeGeneric(wrapped) as WireValue);
      wrapped = writer.finish();
    }
    runHostileCase(wrapped, meta('writer-nested-depth-8'));
    expect(
      wrapped.length,
      `case=writer-nested-depth-8 offset=n/a byte=n/a hex=[${hexCapped(wrapped)}]`,
    ).toBeGreaterThan(seed.length);
  });

  it(`read path: ${100_000} levels of generic nesting yields a value or a typed WireStrictError — never a stack overflow`, () => {
    // The strict `StrictReader.readValue()` recursion stops descending at
    // MAX_SKIP_DEPTH and raises the typed `decode` error, so an extremely
    // deep generic array must NOT escape as a stack-overflow `RangeError`.
    // Any non-`WireStrictError` throw propagates out of `runHostileCase`
    // (and fails this test); it is deliberately not caught, converted or
    // ignored here.
    const levels = 100_000;
    const deep = nestedFixarrayBytes(levels, LEAF_UNSIGNED_1);
    runHostileCase(deep, meta(`read-value-depth-${levels}`));
  });
});
