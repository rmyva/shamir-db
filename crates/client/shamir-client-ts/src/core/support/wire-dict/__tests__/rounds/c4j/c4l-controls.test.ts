/**
 * Round 373 (`InsertOp.on_conflict` wire closure, task brief
 * `373-wire-on-conflict-closure.md`) controls: the seed-driven generated
 * tables of the closure, the shared-vector coverage of the new field, and
 * the byte-exact slice-codec round trip, with every byte cited to its
 * converted Rust oracle (`converted/roots_side/insert_conflict_tests.rs`,
 * the REAL Rust `wire_encode`).
 *
 * - `InsertConflict` (keys 0 `target`, 1 `action`) joins `SLICE_STRUCTS`;
 *   `ConflictAction` (the plain derived externally tagged unit enum,
 *   `rename_all = "lowercase"`) joins `SLICE_ENUMS` with the bare
 *   declaration index (`select` = id 0) — both selected by the generator's
 *   own fixed-point rule, no seed widening of their own;
 * - `InsertOp` grows by the append-only declaration key 4 `on_conflict`
 *   (`Option<InsertConflict>`, default + `skip_serializing_if`), pinned in
 *   the generated table;
 * - the shared JSON fixture grows by ONE accept vector (the select form of
 *   #2196: `InsertConflict { target: ["name"], action: Select }` — the only
 *   declared `ConflictAction` variant) and THREE typed refusals (unknown
 *   action id, wrong slot, truncated), all the `decode` class.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { SLICE_ENUMS, SLICE_STRUCTS } from '../../../ids/generated/nested.gen.js';
import { C4L_SNAPSHOT_ADDITIONS } from '../../../c4k-seeds.js';
import { C4L_SNAPSHOT_ADDITIONS_MIRROR } from '../../../ids/__tests__/adapter-mirror.js';
import { readSliceValue, sliceDepthBudget, writeSliceValue } from '../../../root/nested.js';
import { StrictReader } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';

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

const STRUCT_TABLES = SLICE_STRUCTS as unknown as Readonly<Record<string, {
  readonly deny: boolean;
  readonly fields: readonly {
    readonly index: number;
    readonly wire: string;
    readonly type: string;
    readonly option: boolean;
    readonly vec?: true;
    readonly dv?: unknown;
    readonly serde: readonly (readonly string[])[];
  }[];
}>>;

function bytesOfHex(hex: string): Uint8Array {
  return new Uint8Array((hex.match(/../g) ?? []).map((byte) => Number.parseInt(byte, 16)));
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes).map((byte) => byte.toString(16).padStart(2, '0')).join('');
}

function read(hex: string, type: string): unknown {
  const reader = new StrictReader(bytesOfHex(hex));
  const value = readSliceValue(reader, type, sliceDepthBudget());
  reader.finish();
  return value;
}

function write(type: string, value: unknown): string {
  const writer = new WireWriter();
  writeSliceValue(writer, type, value, sliceDepthBudget());
  return hexOf(writer.finish());
}

/** The exact Rust-oracle hexes (the regenerated `numeric_vectors.json`
 * rows; the values member moved to index 2 `records_idmsgpack`). */
const ACCEPT_HEX = '8200a575736572730482009191010100';
const UNKNOWN_ACTION_HEX = '8300a575736572730291c40581c40101070482009191010101';
const WRONG_SLOT_HEX = '8300a575736572730291c40581c401010704820091910101c0';
const TRUNCATED_HEX = '8300a575736572730291c40581c40101070482';

describe('round 373: the InsertOp.on_conflict generated tables', () => {
  it('the seed-driven round inventory is exactly the two snapshot additions, present in the generated tables', () => {
    // The seed list is CLOSED: exactly the two round-373 snapshot additions,
    // and each one must appear in the generated table its kind selects —
    // `InsertConflict` as a slice STRUCT, `ConflictAction` as a slice
    // ENUM — with no third name.
    expect([...C4L_SNAPSHOT_ADDITIONS].sort()).toEqual(['ConflictAction', 'InsertConflict']);
    // The seed list and the independent mirror (`adapter-mirror.ts`, its own
    // snapshot load) are the SAME closed inventory — neither can drift.
    expect([...C4L_SNAPSHOT_ADDITIONS_MIRROR].sort()).toEqual([...C4L_SNAPSHOT_ADDITIONS].sort());
    expect(SLICE_ENUMS['ConflictAction']).toEqual(['select']);
    expect(SLICE_STRUCTS['InsertConflict']).toBeDefined();
    // InsertOp is now a generated slice type (owner admission granted).
    expect(SLICE_STRUCTS['InsertOp']).toBeDefined();
  });

  it('pins the closure rows in the seed-driven generated tables', () => {
    expect(SLICE_ENUMS['ConflictAction']).toEqual(['select']);
    const conflict = STRUCT_TABLES['InsertConflict'];
    expect(conflict).toBeDefined();
    expect(conflict!.deny).toBe(true);
    // Rust `InsertConflict.target: Vec<IdPath>` (ops/write/insert_conflict.rs
    // `deserialize_targets`/`serialize_targets`; the numeric field-id path
    // grammar, validated one-segment by `validate_targets`): the generated
    // row carries the `u64-array` tag with the serde helper pair.
    expect(conflict!.fields).toEqual([
      { index: 0, wire: 'target', type: 'u64-array', option: false, vec: true, serde: [['deserialize_with', 'deserialize_targets'], ['serialize_with', 'serialize_targets']] },
      { index: 1, wire: 'action', type: 'ConflictAction', option: false, serde: [] },
    ]);
    // InsertOp is now generated: pin the closure member and the wire order
    // straight off the generated table.
    const opFields = STRUCT_TABLES['InsertOp']!.fields;
    expect(opFields.map((field) => field.index)).toEqual([0, 2, 3, 4]);
    expect(opFields[3]).toEqual({
      index: 4,
      wire: 'on_conflict',
      type: 'InsertConflict',
      option: true,
      dv: null,
      serde: [['default'], ['skip_serializing_if', 'Option::is_none']],
    });
    // Append-only: the surviving keys are insert_into (0), records_idmsgpack
    // (2, the values member serde change) and select (3).
    expect(opFields.map((field) => field.wire))
      .toEqual(['insert_into', 'records_idmsgpack', 'select', 'on_conflict']);
  });
});

describe('round 373: the shared InsertOp.on_conflict vectors', () => {
  it('the JSON families are exactly the oracle-pinned accept plus the three typed refusals', () => {
    const accepts = vectors.filter((vector) => vector.type === 'InsertOp' && vector.kind === 'accept');
    const rejects = vectors.filter((vector) => vector.type === 'InsertOp' && vector.kind === 'reject');
    // Round 373/PROC-2c: `records_idmsgpack` is the record-form accept
    // (records members, no values/on_conflict), the select-form vector is
    // the on_conflict slot and `returning-address` pins the returning
    // clause; `insertop-values` was removed with the values member serde
    // change. Six record-form refusals joined the three on_conflict ones.
    expect(accepts.map((vector) => vector.name)).toEqual([
      'insertop-records-idmsgpack', 'insertop-onconflict-select', 'insertop-returning-address',
    ]);
    expect(rejects.map((vector) => vector.name).sort()).toEqual([
      'insertop-reject-onconflict-truncated',
      'insertop-reject-onconflict-unknown-action',
      'insertop-reject-onconflict-wrong-slot',
      'insertop-reject-record-array',
      'insertop-reject-record-duplicate-field-key',
      'insertop-reject-record-multiple-values',
      'insertop-reject-record-noncanonical-field-key',
      'insertop-reject-trailing-bytes',
      'reject-insertop-values-member-1',
    ]);
    expect(vectors.find((vector) => vector.name === 'insertop-onconflict-select')?.hex).toBe(ACCEPT_HEX);
    expect(vectors.find((vector) => vector.name === 'insertop-reject-onconflict-unknown-action')?.hex)
      .toBe(UNKNOWN_ACTION_HEX);
    expect(vectors.find((vector) => vector.name === 'insertop-reject-onconflict-wrong-slot')?.hex)
      .toBe(WRONG_SLOT_HEX);
    expect(vectors.find((vector) => vector.name === 'insertop-reject-onconflict-truncated')?.hex)
      .toBe(TRUNCATED_HEX);
  });

  it('every InsertOp accept vector round trips through the slice codec byte for byte', () => {
    for (const vector of vectors.filter((candidate) => candidate.type === 'InsertOp' && candidate.kind === 'accept')) {
      expect(read(vector.hex, 'InsertOp'), vector.name).toBeDefined();
      const value = read(vector.hex, 'InsertOp');
      expect(write('InsertOp', value), vector.name).toBe(vector.hex);
    }
    // The select-form accept round trips exactly (pinned constant).
    expect(read(ACCEPT_HEX, 'InsertOp')).toBeDefined();
    expect(write('InsertOp', read(ACCEPT_HEX, 'InsertOp'))).toBe(ACCEPT_HEX);
  });

  it('every InsertOp reject vector throws the recorded decode class through the slice codec', () => {
    for (const vector of vectors.filter((candidate) => candidate.type === 'InsertOp' && candidate.kind === 'reject')) {
      expect(vector.error).toBe('decode');
      expect(() => read(vector.hex, 'InsertOp'), vector.name).toThrowError(
        expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }),
      );
    }
    for (const hex of [UNKNOWN_ACTION_HEX, WRONG_SLOT_HEX, TRUNCATED_HEX]) {
      expect(() => read(hex, 'InsertOp'), hex).toThrowError(
        expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }),
      );
    }
  });
});
