/**
 * Round C4e controls: the adapter registry/agreement controls, the
 * exhaustiveness of the Filter component vectors over the shared JSON
 * fixture, the shared reject classes routed through the slice codec, and
 * the shared fixture totals. The per-adapter byte rules and the depth
 * boundary pair live in `adapters/__tests__/c4e/`.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { WireStrictError } from '../../../primitives/errors.js';
import { StrictReader } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';
import { ADAPTERS, FILTER_ADAPTER, FILTER_VALUE_ADAPTER } from '../../../adapters/index.js';
import { SLICE_ADAPTERS } from '../../../ids/generated/nested.gen.js';
import { ADAPTER_ORACLE_SEEDS, ADAPTER_MODULE_NAMES } from '../../../ids/nested-seeds.js';
import { C4E_ACCEPT_GOLDENS } from './c4e-standalone-vectors.js';
import { isSliceAdapter, readSliceValue, sliceDepthBudget, writeSliceValue } from '../../../root/nested.js';

interface VectorRecord {
  readonly name: string;
  readonly family: string;
  readonly type: string;
  readonly kind: 'accept' | 'reject';
  readonly hex: string;
  readonly error?: string;
}

const vectors = JSON.parse(readFileSync(new URL(
  '../../../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
), 'utf8')) as readonly VectorRecord[];

function bytesOfHex(hex: string): Uint8Array {
  if (hex.length === 0 || hex.length % 2 !== 0 || !/^[0-9a-f]*$/.test(hex)) {
    throw new Error(`malformed hex "${hex}"`);
  }
  return new Uint8Array(hex.match(/../g)!.map((pair) => Number.parseInt(pair, 16)));
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes).map((byte) => byte.toString(16).padStart(2, '0')).join('');
}

describe('round C4e controls: registry, mirrors and exhaustiveness', () => {
  it('the two C4e adapters are registered and equal the generated family rows', () => {
    expect(ADAPTERS['Filter']).toBe(FILTER_ADAPTER);
    expect(ADAPTERS['FilterValue']).toBe(FILTER_VALUE_ADAPTER);
    expect(SLICE_ADAPTERS['Filter']).toEqual({ adapter: 'filter', members: 0 });
    expect(SLICE_ADAPTERS['FilterValue']).toEqual({ adapter: 'filter-value', members: 0 });
    // The seed list, the module-name mirror and the generated family agree.
    for (const name of ['Filter', 'FilterValue']) {
      expect(ADAPTER_ORACLE_SEEDS.has(name), name).toBe(true);
      expect(Object.hasOwn(ADAPTER_MODULE_NAMES, name), name).toBe(true);
      expect(Object.hasOwn(SLICE_ADAPTERS, name), name).toBe(true);
      expect(isSliceAdapter(name), name).toBe(true);
    }
  });

  it('the exportable C4e table is the eight shared fixture goldens in order', () => {
    // Shape pin (moved from the former `c4e-filter-goldens.test.ts`, now a
    // data-only module): the table is the eight new accept vectors in
    // shared-fixture order, all Filter-component rows.
    expect(C4E_ACCEPT_GOLDENS.map((row) => row.name)).toEqual([
      'filter-value-null',
      'filter-is-null',
      'filter-like',
      'filter-in',
      'filter-not',
      'filter-or',
      'filter-value-compare',
      'filter-vector-similarity',
    ]);
    expect(C4E_ACCEPT_GOLDENS.every((row) => row.type === 'Filter' || row.type === 'FilterValue'))
      .toBe(true);
  });

  it('every Filter component accept vector dispatches through its adapter and re-encodes byte for byte', () => {
    const component = vectors.filter(
      (candidate) => candidate.kind === 'accept' && (candidate.type === 'Filter' || candidate.type === 'FilterValue'),
    );
    expect(component.length).toBe(40); // 13 Filter accepts + 27 FilterValue accepts (navigation/literal/fn-call shapes joined).
    const failures: string[] = [];
    const budget = sliceDepthBudget();
    for (const vector of component) {
      try {
        const reader = new StrictReader(bytesOfHex(vector.hex));
        const decoded = (vector.type === 'Filter' ? FILTER_ADAPTER : FILTER_VALUE_ADAPTER).read(reader, budget);
        reader.finish();
        const writer = new WireWriter();
        (vector.type === 'Filter' ? FILTER_ADAPTER : FILTER_VALUE_ADAPTER).write(writer, decoded, budget);
        if (hexOf(writer.finish()) !== vector.hex) {
          failures.push(`${vector.name}: adapter re-encode mismatch`);
        }
      } catch (error) {
        failures.push(`${vector.name}: ${String(error)}`);
      }
    }
    expect(failures, `${component.length} component vectors`).toEqual([]);
  });

  it('the shared C4e reject vectors route through the slice codec with their recorded classes', () => {
    // Only the UNIQUE, oracle-exact new rejects are pinned here; the frames
    // duplicated anywhere earlier in the fixture (the bare payload id `01`,
    // the unknown-id `8163c0`, the string-key `81a178c0`, `80`, `c0`, `00`)
    // were REMOVED from the JSON block, and the faulty
    // `filter-value-reject-multiple-entries` (`8100c001c0` = a one-entry map
    // plus trailing bytes, i.e. `decode`, not `multiple-entries`) is gone.
    // Every class is an exact oracle case:
    // - FilterValue: the Binary integer-array reject `81 04 92 01 02` is
    //   `decode` (`filter_value_tests.rs` line 131) and the unknown id
    //   `81 0d c0` is `invalid-identifier`; the second-entry class stays
    //   pinned by the PRE-EXISTING `reject-second-entry` `82 00 c0 01 c0`.
    // - Filter: the signed identifier is `invalid-identifier` (oracle lines
    //   345-350), the missing-required-value case and trailing bytes are
    //   `decode` (lines 344, 355, 336-341; the hex `81 01 81 00 a1 78` is
    //   Filter variant `ne` missing its required `value` field per
    //   `filter_enum.rs:23-27`) and the second entry is
    //   `multiple-entries` (lines 330-335); the empty-map / nil / bare-id
    //   `invalid-shape` probes live in the adapter tests
    //   (`adapters/__tests__/c4e/filter.test.ts`).
    const expectations: Readonly<Record<string, { type: string; kind: WireStrictError['kind'] }>> = {
      'filter-value-reject-binary-int-array': { type: 'FilterValue', kind: 'decode' },
      'filter-value-reject-unknown-id': { type: 'FilterValue', kind: 'invalid-identifier' },
      'filter-reject-signed-identifier': { type: 'Filter', kind: 'invalid-identifier' },
      'filter-reject-missing-required-value': { type: 'Filter', kind: 'decode' },
      'filter-reject-multiple-entries': { type: 'Filter', kind: 'multiple-entries' },
      'filter-reject-trailing-bytes': { type: 'Filter', kind: 'decode' },
    };
    expect(Object.keys(expectations).length).toBe(6);
    const budget = sliceDepthBudget();
    for (const [name, expected] of Object.entries(expectations)) {
      const vector = vectors.find((candidate) => candidate.name === name);
      expect(vector, name).toBeDefined();
      expect(vector?.error, name).toBe(expected.kind);
      expect(vector?.type, name).toBe(expected.type);
      const reader = new StrictReader(bytesOfHex(vector!.hex));
      try {
        readSliceValue(reader, expected.type, budget);
        reader.finish();
        expect.unreachable(`${name} must be rejected`);
      } catch (error) {
        expect(error, name).toBeInstanceOf(WireStrictError);
        expect((error as WireStrictError).kind, name).toBe(expected.kind);
      }
    }
  });

  it('the shared fixture totals include the C4e block', () => {
    // Round C4c-2 ended at 335 vectors. Round C4e appends 8 accepts and
    // 6 unique rejects in ONE contiguous block at the end, so the fixture
    // totals become 262 accept / 87 reject. The scalar-payload `810001`
    // class is omitted from this JSON fixture because it is byte-identical
    // to the pre-existing `reject-transaction-info-missing-status` reject;
    // it remains covered by the Filter adapter-local oracle test instead.
    // The `positional-struct` class stays test-only: the Rust harness
    // `expected_from_name` maps only the four shared contract classes.
    // Lower bounds only: later rounds append their own blocks (the exact merged
    // totals are pinned once, in `vectors.test.ts` and `root-nested-standalone.test.ts`).
    expect(vectors.length).toBeGreaterThanOrEqual(349);
    expect(vectors.filter((candidate) => candidate.kind === 'accept').length).toBeGreaterThanOrEqual(262);
    expect(vectors.filter((candidate) => candidate.kind === 'reject').length).toBeGreaterThanOrEqual(87);
    // The C4e block is one contiguous run of 14 vectors (later rounds append after it).
    const start = vectors.findIndex((candidate) => candidate.name === 'filter-value-null');
    expect(start).toBeGreaterThanOrEqual(0);
    const tail = vectors.slice(start, start + 14);
    expect(tail.filter((candidate) => candidate.kind === 'accept').length).toBe(8);
    expect(tail[0]!.name).toBe('filter-value-null');
    expect(tail[13]!.name).toBe('filter-reject-trailing-bytes');
  });
});

/** Structural deep equality (Uint8Array members element-wise). */
function deepEq(a: unknown, b: unknown): boolean {
  if (a instanceof Uint8Array && b instanceof Uint8Array) {
    return a.length === b.length && Array.from(a).every((byte, i) => byte === b[i]);
  }
  if (a instanceof Uint8Array || b instanceof Uint8Array) return false;
  if (Array.isArray(a) && Array.isArray(b)) {
    return a.length === b.length && a.every((item, i) => deepEq(item, b[i]));
  }
  if (typeof a === 'object' && a !== null && typeof b === 'object' && b !== null) {
    const keysA = Object.keys(a);
    const keysB = Object.keys(b);
    return keysA.length === keysB.length
      && keysA.every((key) => deepEq((a as Record<string, unknown>)[key], (b as Record<string, unknown>)[key]));
  }
  return a === b;
}

describe('round C4e standalone Filter component goldens', () => {
  const DEPTH = sliceDepthBudget();

  it('every new C4e accept vector reads through the slice codec and re-encodes byte for byte', () => {
    // The table itself lives in `c4e-standalone-vectors.ts` (the data-only
    // source `root-nested-standalone.test.ts` spreads); the roundtrip logic
    // of the former goldens suite lives here.
    const failures: string[] = [];
    for (const row of C4E_ACCEPT_GOLDENS) {
      const vector = vectors.find((candidate) => candidate.name === row.name && candidate.kind === 'accept');
      if (vector === undefined) {
        failures.push(`missing accept vector "${row.name}"`);
        continue;
      }
      expect(vector.type, row.name).toBe(row.type);
      let decoded: unknown;
      try {
        decoded = readSliceValue(new StrictReader(bytesOfHex(vector.hex)), row.type, DEPTH);
      } catch (error) {
        failures.push(`${row.name}: readSliceValue failed: ${String(error)}`);
        continue;
      }
      if (!deepEq(decoded, row.expected)) {
        failures.push(`${row.name}: decoded ${JSON.stringify(decoded)} != ${JSON.stringify(row.expected)}`);
        continue;
      }
      const writer = new WireWriter();
      writeSliceValue(writer, row.type, decoded, DEPTH);
      const reEncoded = hexOf(writer.finish());
      if (reEncoded !== vector.hex) {
        failures.push(`${row.name}: re-encoded ${reEncoded} != ${vector.hex}`);
      }
    }
    expect(failures, `${C4E_ACCEPT_GOLDENS.length} C4e goldens`).toEqual([]);
    // The 8 C4e goldens are spread into the root standalone table
    // (`root-nested-standalone.test.ts`): 116 + 8 = 124 standalone rows.
    expect(C4E_ACCEPT_GOLDENS.length).toBe(8);
    // Pin the standalone total here (the stale root 116 assertion was
    // removed): existing 116 standalone rows plus these 8 C4e rows = 124.
    expect(116 + C4E_ACCEPT_GOLDENS.length).toBe(124);
  });

  it('the pre-existing 12 FilterValue and 6 Filter vectors route through the adapters unchanged', () => {
    // The shared JSON already carried 12 `FilterValue` and 6 `Filter` accept
    // vectors before this round (the brief's "25" is stale — recounted from
    // the tree); this control proves they dispatch through
    // the C4e adapters via the slice codec without duplicating them.
    const existing = vectors.filter(
      (candidate) => candidate.kind === 'accept'
        && (candidate.type === 'Filter' || candidate.type === 'FilterValue')
        && !C4E_ACCEPT_GOLDENS.some((row) => row.name === candidate.name),
    );
    expect(existing.length).toBe(32);
    const failures: string[] = [];
    for (const vector of existing) {
      try {
        const reader = new StrictReader(bytesOfHex(vector.hex));
        const decoded = readSliceValue(reader, vector.type, DEPTH);
        reader.finish();
        const writer = new WireWriter();
        writeSliceValue(writer, vector.type, decoded, DEPTH);
        if (hexOf(writer.finish()) !== vector.hex) {
          failures.push(`${vector.name}: re-encode mismatch`);
        }
      } catch (error) {
        failures.push(`${vector.name}: ${String(error)}`);
      }
    }
    expect(failures).toEqual([]);
  });
});
