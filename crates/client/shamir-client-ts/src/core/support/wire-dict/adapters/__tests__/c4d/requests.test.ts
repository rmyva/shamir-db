/**
 * The round C4d request adapters (`ListActivityReq`, `ListShapeStatsReq`,
 * `ResetShapeStatsReq` in `../../impl/c4d/requests.ts`): oracle-cited
 * rejects read through the slice codec, per-adapter wrong-shape controls,
 * the accept-vector round trip through the CLOSED registry, and the
 * exhaustiveness control (every round adapter is a generated
 * `SLICE_ADAPTERS` row, a registry entry and an accept vector). The
 * standalone accept goldens live in `../../../__tests__/c4d-standalone-vectors.ts`
 * and the round's root-frame / byte-array controls in
 * `../../../__tests__/c4d-controls.test.ts`.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { StrictReader } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';
import { WireStrictError } from '../../../primitives/errors.js';
import {
  getAdapter,
  ADAPTERS,
  LIST_ACTIVITY_REQ_ADAPTER,
  LIST_SHAPE_STATS_REQ_ADAPTER,
  RESET_SHAPE_STATS_REQ_ADAPTER,
} from '../../index.js';
import { isSliceAdapter, readSliceValue, sliceDepthBudget } from '../../../root/nested.js';
import { SLICE_ADAPTERS } from '../../../ids/generated/nested.gen.js';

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
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i += 1) {
    out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes).map((byte) => byte.toString(16).padStart(2, '0')).join('');
}

const DEPTH = sliceDepthBudget();

describe('round C4d adapters: oracle-cited reject classes', () => {
  const CASES: readonly { name: string; type: string; kind: string }[] = [
    // `{0: All, 1: Sessions, 4: nil}` — the wire-mode `Wire` struct has
    // `deny_unknown_fields`, so an unknown member id is a serde
    // `unknown_field` error — `Decode`
    // (`list_activity_req_tests.rs` lines 133-137).
    { name: 'reject-list-activity-unknown-id', type: 'ListActivityReq', kind: 'decode' },
    // Signed identifier at the member position — `InvalidIdentifier`
    // (`list_activity_req_tests.rs` lines 143-145).
    { name: 'reject-list-activity-signed-identifier', type: 'ListActivityReq', kind: 'invalid-identifier' },
    // Nil at the struct site — `Decode` (`list_activity_req_tests.rs` line 146).
    { name: 'reject-list-activity-nil', type: 'ListActivityReq', kind: 'decode' },
    // Unknown member id 2 — `Decode` (`list_shape_stats_req_tests.rs` lines 73-76).
    { name: 'reject-list-shape-stats-unknown-id', type: 'ListShapeStatsReq', kind: 'decode' },
    // String identifier — `InvalidIdentifier` (`list_shape_stats_req_tests.rs` lines 82-86).
    { name: 'reject-list-shape-stats-string-identifier', type: 'ListShapeStatsReq', kind: 'invalid-identifier' },
    // Unknown member id 1 — `Decode` (`reset_shape_stats_req_tests.rs` lines 64-67).
    { name: 'reject-reset-shape-stats-unknown-id', type: 'ResetShapeStatsReq', kind: 'decode' },
    // String identifier — `InvalidIdentifier` (`reset_shape_stats_req_tests.rs` lines 68-70).
    { name: 'reject-reset-shape-stats-string-identifier', type: 'ResetShapeStatsReq', kind: 'invalid-identifier' },
  ];

  it('every C4d reject vector throws the pinned class through the slice codec and the registry', () => {
    for (const entry of CASES) {
      const vector = vectors.find((candidate) => candidate.name === entry.name);
      expect(vector, entry.name).toBeDefined();
      expect(vector!.error, entry.name).toBe(entry.kind);
      const reader = new StrictReader(bytesOfHex(vector!.hex));
      let kind: string | undefined;
      try {
        readSliceValue(reader, entry.type, DEPTH);
        reader.finish();
      } catch (error) {
        if (error instanceof WireStrictError) kind = error.kind;
      }
      expect(kind, entry.name).toBe(entry.kind);
    }
  });
});

describe('round C4d adapters: wrong-shape controls', () => {
  it('each adapter rejects undeclared named-form fields (write-side strictness)', () => {
    expect(() => LIST_ACTIVITY_REQ_ADAPTER.write(new WireWriter(), { scope: 'own', kind: 'requests', bogus: 1 }, DEPTH))
      .toThrowError(/undeclared field/);
    expect(() => LIST_SHAPE_STATS_REQ_ADAPTER.write(new WireWriter(), { repo: 'main', limit: 1, bogus: null }, DEPTH))
      .toThrowError(/undeclared field/);
    expect(() => RESET_SHAPE_STATS_REQ_ADAPTER.write(new WireWriter(), { repo: 'main', bogus: true }, DEPTH))
      .toThrowError(/undeclared field/);
  });

  it('each adapter rejects a missing required member and wrong member types', () => {
    expect(() => LIST_ACTIVITY_REQ_ADAPTER.write(new WireWriter(), { scope: 'own', limit: 1 }, DEPTH))
      .toThrowError();
    expect(() => LIST_SHAPE_STATS_REQ_ADAPTER.write(new WireWriter(), { limit: 4 }, DEPTH))
      .toThrowError(/requires "repo"/);
    expect(() => RESET_SHAPE_STATS_REQ_ADAPTER.write(new WireWriter(), {}, DEPTH))
      .toThrowError(/requires "repo"/);
    expect(() => LIST_ACTIVITY_REQ_ADAPTER.write(new WireWriter(), { scope: 'own', kind: 'requests', limit: 'x' }, DEPTH))
      .toThrowError(/unsigned 32-bit/);
    expect(() => LIST_ACTIVITY_REQ_ADAPTER.write(new WireWriter(), { scope: 'own', kind: 'requests', continuation: 3 }, DEPTH))
      .toThrowError(/requires a string/);
    expect(() => RESET_SHAPE_STATS_REQ_ADAPTER.write(new WireWriter(), { repo: 5 }, DEPTH))
      .toThrowError(/requires a string/);
    expect(() => LIST_ACTIVITY_REQ_ADAPTER.read(new StrictReader(new Uint8Array([0xc0])), DEPTH))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('each adapter round trips its accept vectors through getAdapter', () => {
    const names = [
      'list-activity-with-options',
      'list-activity-without-options',
      'list-activity-scope-all-kind-all',
      'list-shape-stats-req-with-limit',
      'list-shape-stats-req-without-limit',
      'reset-shape-stats-req',
    ];
    for (const name of names) {
      const vector = vectors.find((candidate) => candidate.name === name && candidate.kind === 'accept');
      expect(vector, name).toBeDefined();
      const reader = new StrictReader(bytesOfHex(vector!.hex));
      const decoded = getAdapter(vector!.type).read(reader, DEPTH);
      reader.finish();
      const writer = new WireWriter();
      getAdapter(vector!.type).write(writer, decoded, DEPTH);
      expect(hexOf(writer.finish()), name).toBe(vector!.hex);
    }
  });
});

describe('round C4d adapters: exhaustiveness control', () => {
  it('every round adapter is a generated family row, a registry entry and an accept vector', () => {
    for (const adapter of [LIST_ACTIVITY_REQ_ADAPTER, LIST_SHAPE_STATS_REQ_ADAPTER, RESET_SHAPE_STATS_REQ_ADAPTER]) {
      expect(Object.hasOwn(SLICE_ADAPTERS, adapter.typeName), adapter.typeName).toBe(true);
      expect(getAdapter(adapter.typeName).typeName, adapter.typeName).toBe(adapter.typeName);
      expect(isSliceAdapter(adapter.typeName), adapter.typeName).toBe(true);
      const accept = vectors.find((candidate) => candidate.kind === 'accept' && candidate.type === adapter.typeName);
      expect(accept, `${adapter.typeName} accept vector`).toBeDefined();
    }
    // The registry still equals the generated family exactly (the C4c-2
    // closure invariant, now including the round C4d entries).
    expect(Object.keys(SLICE_ADAPTERS).sort()).toEqual(Object.keys(ADAPTERS).sort());
  });
});

describe('round C4d adapters: positional-array header is the positional-struct class', () => {
  // A positional msgpack ARRAY where the keyed member map is expected keeps
  // its `PositionalStruct` error class through `readStructHeader` (the class
  // survives the scalar→decode remap of `readWireStructHeader`). Each case is
  // the EXACT positional oracle byte array; no JSON vectors.
  const CASES: readonly { type: string; hex: string; oracle: string }[] = [
    // `assert_positional_error(&[0x94, 0x00, 0x00, 0x00, 0x00])`
    // (`list_activity_req_tests.rs` line 152): fixarray(4) of four zeros.
    // Recount: 94 00 00 00 00 = 5 bytes, 10 hex digits, even.
    { type: 'ListActivityReq', hex: '9400000000', oracle: 'list_activity_req_tests.rs:152' },
    // `positional = [0x92, 0xa4, b'm', b'a', b'i', b'n', 0x40]`
    // (`list_shape_stats_req_tests.rs` line 111): fixarray(2) ["main", 64].
    // Recount: 92 a4 6d 61 69 6e 40 = 7 bytes, 14 hex digits, even.
    { type: 'ListShapeStatsReq', hex: '92a46d61696e40', oracle: 'list_shape_stats_req_tests.rs:111' },
    // `positional = [0x91, 0xa4, b'm', b'a', b'i', b'n']`
    // (`reset_shape_stats_req_tests.rs` line 60): fixarray(1) ["main"].
    // Recount: 91 a4 6d 61 69 6e = 6 bytes, 12 hex digits, even.
    { type: 'ResetShapeStatsReq', hex: '91a46d61696e', oracle: 'reset_shape_stats_req_tests.rs:60' },
  ];

  it('every adapter classifies its oracle positional array as positional-struct', () => {
    for (const entry of CASES) {
      const reader = new StrictReader(bytesOfHex(entry.hex));
      let kind: string | undefined;
      try {
        getAdapter(entry.type).read(reader, DEPTH);
      } catch (error) {
        if (error instanceof WireStrictError) kind = error.kind;
      }
      expect(kind, `${entry.type} (${entry.oracle})`).toBe('positional-struct');
    }
  });
});
