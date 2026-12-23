import { describe, expect, it } from 'vitest';

import { MAX_SKIP_DEPTH, StrictReader, type WireValue } from '../../primitives/reader.js';
import { WireStrictError } from '../../primitives/errors.js';
import { WireWriter } from '../../primitives/writer.js';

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

describe('hostile: readValue nesting at and past MAX_SKIP_DEPTH', () => {
  it(`arrays: exactly ${MAX_SKIP_DEPTH} array headers with a scalar leaf returns a value promptly`, () => {
    const bytes = nestedFixarrayBytes(MAX_SKIP_DEPTH, LEAF_UNSIGNED_1);
    const { value, thrown, elapsed } = readOrThrow(bytes);
    expect(thrown).toBeUndefined();
    expect(value).toBeDefined();
    expect(elapsed).toBeLessThan(2000);
  });

  it(`arrays: ${MAX_SKIP_DEPTH + 1} array headers with a scalar leaf is a typed decode error promptly`, () => {
    const bytes = nestedFixarrayBytes(MAX_SKIP_DEPTH + 1, LEAF_UNSIGNED_1);
    const { value, thrown, elapsed } = readOrThrow(bytes);
    expect(value).toBeUndefined();
    expect(thrown instanceof WireStrictError).toBe(true);
    expect((thrown as WireStrictError).kind).toBe('decode');
    expect(elapsed).toBeLessThan(2000);
  });

  it(`maps nested in arrays: exactly ${MAX_SKIP_DEPTH} containers (255 array headers + one map) returns a map promptly`, () => {
    const bytes = nestedFixarrayBytes(MAX_SKIP_DEPTH - 1, LEAF_MAP_1_1);
    const { value, thrown, elapsed } = readOrThrow(bytes);
    expect(thrown).toBeUndefined();
    const inner = unwrapArrays(value, MAX_SKIP_DEPTH - 1) as { entries?: unknown } | undefined;
    expect(inner?.entries).toEqual([
      { key: 1, value: 1 },
    ]);
    expect(elapsed).toBeLessThan(2000);
  });

  it(`maps nested in arrays: ${MAX_SKIP_DEPTH + 1} containers (256 array headers + one map) is a typed decode error promptly`, () => {
    const bytes = nestedFixarrayBytes(MAX_SKIP_DEPTH, LEAF_MAP_1_1);
    const { value, thrown, elapsed } = readOrThrow(bytes);
    expect(value).toBeUndefined();
    expect(thrown instanceof WireStrictError).toBe(true);
    expect((thrown as WireStrictError).kind).toBe('decode');
    expect(elapsed).toBeLessThan(2000);
  });
});
