import { describe, expect, it } from 'vitest';

import { MAX_SKIP_DEPTH, StrictReader, type WireMap, type WireValue } from '../../primitives/reader.js';
import { WireStrictError } from '../../primitives/errors.js';
import { WireWriter } from '../../primitives/writer.js';
import { CASE_TIME_BUDGET_MS, diagnostic, meta } from './prng.js';

const FIXARRAY1_HEADER: Uint8Array = (() => {
  const writer = new WireWriter();
  writer.writeArrayHeader(1);
  return writer.finish();
})();

const LEAF_UNSIGNED_1: Uint8Array = (() => {
  const writer = new WireWriter();
  writer.writeUnsigned(1);
  return writer.finish();
})();

const LEAF_MAP_1_1: Uint8Array = (() => {
  const writer = new WireWriter();
  writer.writeMapHeader(1);
  writer.writeUnsigned(1);
  writer.writeUnsigned(1);
  return writer.finish();
})();

function nestedFixarrayBytes(levels: number, leaf: Uint8Array): Uint8Array {
  const headerByte = FIXARRAY1_HEADER[0]!;
  const out = new Uint8Array(levels + leaf.length);
  for (let i = 0; i < levels; i += 1) {
    out[i] = headerByte;
  }
  out.set(leaf, levels);
  return out;
}

function readOrThrow(bytes: Uint8Array): { value?: WireValue; thrown?: unknown; elapsed: number } {
  const reader = new StrictReader(bytes);
  const started = Date.now();
  try {
    const value = reader.readValue();
    reader.finish();
    return { value, elapsed: Date.now() - started };
  } catch (error) {
    return { thrown: error, elapsed: Date.now() - started };
  }
}

function unwrapArrays(value: WireValue | undefined, levels: number): WireValue | undefined {
  let current = value;
  for (let i = 0; i < levels; i += 1) {
    if (!Array.isArray(current)) {
      return undefined;
    }
    current = current[0];
  }
  return current;
}

function expectTypedDecode(thrown: unknown, caseMeta: ReturnType<typeof meta>, bytes: Uint8Array): void {
  expect(thrown instanceof WireStrictError, `expected WireStrictError; ${diagnostic(caseMeta, bytes)}`).toBe(true);
  expect((thrown as WireStrictError).kind, `expected kind decode; ${diagnostic(caseMeta, bytes)}`).toBe('decode');
}

describe('hostile: readValue nesting at and past MAX_SKIP_DEPTH', () => {
  it(`arrays: exactly ${MAX_SKIP_DEPTH} array headers with a scalar leaf returns a value within budget`, () => {
    const bytes = nestedFixarrayBytes(MAX_SKIP_DEPTH, LEAF_UNSIGNED_1);
    const caseMeta = meta(`read-value-array-at-bound-${MAX_SKIP_DEPTH}`);
    const { value, thrown, elapsed } = readOrThrow(bytes);
    expect(thrown, `at-bound readValue threw; ${diagnostic(caseMeta, bytes)}`).toBeUndefined();
    expect(value, `at-bound readValue returned no value; ${diagnostic(caseMeta, bytes)}`).toBeDefined();
    expect(elapsed, `at-bound case exceeded budget; ${diagnostic(caseMeta, bytes)}`).toBeLessThan(CASE_TIME_BUDGET_MS);
  });

  it(`arrays: ${MAX_SKIP_DEPTH + 1} array headers with a scalar leaf is a typed decode error within budget`, () => {
    const bytes = nestedFixarrayBytes(MAX_SKIP_DEPTH + 1, LEAF_UNSIGNED_1);
    const caseMeta = meta(`read-value-array-over-bound-${MAX_SKIP_DEPTH + 1}`);
    const { value, thrown, elapsed } = readOrThrow(bytes);
    expect(value, `over-bound readValue returned a value; ${diagnostic(caseMeta, bytes)}`).toBeUndefined();
    expectTypedDecode(thrown, caseMeta, bytes);
    expect(elapsed, `over-bound case exceeded budget; ${diagnostic(caseMeta, bytes)}`).toBeLessThan(CASE_TIME_BUDGET_MS);
  });

  it(`maps nested in arrays: exactly ${MAX_SKIP_DEPTH} containers (255 array headers + one map) returns a map within budget`, () => {
    const bytes = nestedFixarrayBytes(MAX_SKIP_DEPTH - 1, LEAF_MAP_1_1);
    const caseMeta = meta(`read-value-map-in-array-at-bound-${MAX_SKIP_DEPTH}`);
    const { value, thrown, elapsed } = readOrThrow(bytes);
    expect(thrown, `at-bound readValue threw; ${diagnostic(caseMeta, bytes)}`).toBeUndefined();
    const inner = unwrapArrays(value, MAX_SKIP_DEPTH - 1) as WireMap | undefined;
    expect(inner?.entries, `expected the innermost map; ${diagnostic(caseMeta, bytes)}`).toEqual([{ key: 1, value: 1 }]);
    expect(elapsed, `at-bound case exceeded budget; ${diagnostic(caseMeta, bytes)}`).toBeLessThan(CASE_TIME_BUDGET_MS);
  });

  it(`maps nested in arrays: ${MAX_SKIP_DEPTH + 1} containers (256 array headers + one map) is a typed decode error within budget`, () => {
    const bytes = nestedFixarrayBytes(MAX_SKIP_DEPTH, LEAF_MAP_1_1);
    const caseMeta = meta(`read-value-map-in-array-over-bound-${MAX_SKIP_DEPTH + 1}`);
    const { value, thrown, elapsed } = readOrThrow(bytes);
    expect(value, `over-bound readValue returned a value; ${diagnostic(caseMeta, bytes)}`).toBeUndefined();
    expectTypedDecode(thrown, caseMeta, bytes);
    expect(elapsed, `over-bound case exceeded budget; ${diagnostic(caseMeta, bytes)}`).toBeLessThan(CASE_TIME_BUDGET_MS);
  });
});
