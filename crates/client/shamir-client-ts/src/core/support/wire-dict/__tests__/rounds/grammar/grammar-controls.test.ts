/**
 * The grammar-round (task #2114) drift/mirror/exhaustiveness controls: the
 * closed covered set of the two new member forms (the DOUBLE-OPTION member
 * of `BufferConfigPatch` and the TUPLE-PAIR member of `InternerDelta`),
 * the regression that the three double-option states stay distinguishable
 * after a round trip, the oracle-pinned reject classes, and the shared
 * vector totals of the round.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { WireStrictError } from '../../../primitives/errors.js';
import { StrictReader } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';
import { SLICE_STRUCTS } from '../../../ids/generated/nested.gen.js';
import { generateNestedTables } from '../../../ids/generate-nested.js';
import { clientSnapshot } from '../../../ids/pinned-member-facts.js';
import { GRAMMAR_NESTED_ACCEPT_VECTORS } from './grammar-standalone.js';
import { isSliceStruct, readSliceValue, writeSliceValue, sliceDepthBudget } from '../../../root/nested.js';

/** The part of the snapshot the mutated-snapshot controls read. */
interface SnapshotField {
  readonly wire: string;
  readonly type: string;
  readonly serde?: readonly { readonly name: string; readonly value?: string }[];
}
interface SnapshotVariant {
  readonly wire: string;
  readonly shape: string;
  readonly fields?: readonly SnapshotField[];
}
interface SnapshotType {
  readonly kind?: string;
  readonly impl?: string;
  readonly fields?: readonly SnapshotField[];
  readonly variants?: readonly SnapshotVariant[];
}
interface Snapshot {
  readonly types: Record<string, SnapshotType>;
}

const snapshotUrl = new URL(
  // Ten ups: grammar -> rounds -> __tests__ -> wire-dict -> support -> core ->
  // src -> shamir-client-ts -> client -> crates -> the worktree root.
  '../../../../../../../../../../docs/guide-docs/client-server-protocol-spec/wire-dictionary.json',
  import.meta.url,
);
const committedNestedUrl = new URL('../../../ids/generated/nested.gen.ts', import.meta.url);
const snapshot = clientSnapshot(JSON.parse(readFileSync(snapshotUrl, 'utf8')) as Snapshot);
const committedNested = readFileSync(committedNestedUrl, 'utf8');

interface VectorRecord {
  readonly name: string;
  readonly family: string;
  readonly type: string;
  readonly kind: 'accept' | 'reject';
  readonly hex: string;
  readonly error?: string;
}

const vectors = JSON.parse(readFileSync(new URL(
  // Ten ups to the worktree root, then the shared fixture under `crates/`.
  '../../../../../../../../../../crates/query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
), 'utf8')) as readonly VectorRecord[];

function bytesOfHex(hex: string): Uint8Array {
  if (hex.length === 0 || hex.length % 2 !== 0 || !/^[0-9a-f]*$/.test(hex)) {
    throw new Error(`malformed vector hex "${hex}"`);
  }
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i += 1) {
    out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes)
    .map((byte) => byte.toString(16).padStart(2, '0'))
    .join('');
}

const DEPTH = sliceDepthBudget();

describe('grammar round: closed covered set', () => {
  it('the grammar slice additions are exactly the three oracle-seeded structs', () => {
    // `BufferConfigPatch` rides the DOUBLE-OPTION seed
    // (`DOUBLE_OPTION_STRUCT_SEEDS`), `InternerDelta` the TUPLE-PAIR seed
    // (`TUPLE_PAIR_STRUCT_SEEDS`) and `AlterBufferConfigOp` closes over the
    // patch through `STRUCT_ORACLE_SEEDS` (buffer_ops_tests.rs 48-62).
    for (const name of ['BufferConfigPatch', 'AlterBufferConfigOp', 'InternerDelta']) {
      expect(Object.hasOwn(SLICE_STRUCTS, name), name).toBe(true);
      expect(isSliceStruct(name), name).toBe(true);
    }
    // The generated patch row carries the double flag and NO dv; the delta
    // row carries the `u64-string` tuple tag as a `Vec`.
    interface Row {
      readonly wire: string;
      readonly type: string;
      readonly dv?: unknown;
      readonly double?: true;
      readonly vec?: true;
    }
    const patch = SLICE_STRUCTS['BufferConfigPatch'] as unknown as { readonly deny: boolean; readonly fields: readonly Row[] };
    expect(patch.deny).toBe(true);
    const ttl = patch.fields.find((field) => field.wire === 'ttl_ms')!;
    expect(ttl.double).toBe(true);
    expect(ttl.dv).toBeUndefined();
    const delta = SLICE_STRUCTS['InternerDelta'] as unknown as { readonly deny: boolean; readonly fields: readonly Row[] };
    expect(delta.deny).toBe(false);
    const entries = delta.fields.find((field) => field.wire === 'entries')!;
    expect(entries.type).toBe('u64-string');
    expect(entries.vec).toBe(true);
    // The unseeded riders stay OUT (fail-closed): `BatchOp` still needs
    // `Filter`/`FilterValue` and has no exact-byte oracle of its own here.
    expect(isSliceStruct('BatchOp')).toBe(false);
  });

  it('removing the pinned double-option annotation evicts BufferConfigPatch AND AlterBufferConfigOp', () => {
    // Mutated-snapshot drift control: stripping `deserialize_with =
    // deserialize_double_option` from the patch's `ttl_ms` makes the member
    // inadmissible (the double-option form is ONLY the exact type + fact),
    // so `BufferConfigPatch` leaves the fixed point and its dependent
    // `AlterBufferConfigOp` (member 2 `patch`) is evicted with it.
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const entry = mutated.types['BufferConfigPatch']!;
    const fields = entry.fields!.map((field) =>
      field.wire === 'ttl_ms'
        ? {
            ...field,
            serde: (field.serde ?? []).filter((fact) => !(fact.name === 'deserialize_with' && fact.value === 'deserialize_double_option')),
          }
        : field,
    );
    mutated.types['BufferConfigPatch'] = { ...entry, fields };
    const generated = generateNestedTables(mutated);
    expect(generated).not.toBe(committedNested);
    expect(generated.includes("'BufferConfigPatch'")).toBe(false);
    expect(generated.includes("'AlterBufferConfigOp'")).toBe(false);
    // The unmutated snapshot still reproduces the committed tables.
    expect(generateNestedTables(snapshot)).toBe(committedNested);
  });

  it('the grammar accept table is exactly the nineteen shared goldens, exhaustively', () => {
    expect(GRAMMAR_NESTED_ACCEPT_VECTORS.length).toBe(19);
    const names = new Set(GRAMMAR_NESTED_ACCEPT_VECTORS.map((row) => row.name));
    const jsonNames = vectors
      .filter((candidate) => candidate.kind === 'accept'
        && ['BufferConfigPatch', 'AlterBufferConfigOp', 'InternerDelta'].includes(candidate.type))
      .map((candidate) => candidate.name);
    expect([...names].sort()).toEqual([...jsonNames].sort());
  });

  it('the shared vector totals of the round hold', () => {
    // Lower bounds only: later rounds append their own blocks (the exact merged
    // totals are pinned once, in `vectors.test.ts` and `root-nested-standalone.test.ts`).
    expect(vectors.length).toBeGreaterThanOrEqual(360);
    expect(vectors.filter((candidate) => candidate.kind === 'reject').length).toBeGreaterThanOrEqual(90);
  });

  it('no externally tagged enum variant rides the new member forms (empty variant-form seeds)', () => {
    // Fail-closed enum gate control: the closed enum+variant seed sets of the
    // two new member forms are EMPTY, so they admit no enum candidate. The
    // snapshot pins that premise: no externally tagged enum variant member
    // carries either form, hence no enum variant gains selection (any gain
    // would drift the committed tables).
    const riders: string[] = [];
    for (const [name, entry] of Object.entries(snapshot.types)) {
      if (entry.kind !== 'enum' || entry.impl !== 'derived') continue;
      for (const variant of entry.variants ?? []) {
        for (const field of variant.fields ?? []) {
          const ridesDoubleOption =
            field.type === 'Option<Option<u64>>' &&
            (field.serde ?? []).some((fact) => fact.name === 'deserialize_with' && fact.value === 'deserialize_double_option');
          if (ridesDoubleOption || field.type === 'Vec<(u64, String)>') riders.push(`${name}::${variant.wire}::${field.wire}`);
        }
      }
    }
    expect(riders).toEqual([]);
    expect(generateNestedTables(snapshot)).toBe(committedNested);
  });
});

describe('grammar round: the three double-option states stay distinguishable', () => {
  // PATCH_EMPTY `80` / PATCH_TTL_NULL `8102c0` / PATCH_TTL_127 `81027f`
  // (buffer_config_tests.rs lines 184-190, asserted 237-254).
  it('absent key, null and number decode to three different named forms and round trip', () => {
    const empty = readSliceValue(new StrictReader(bytesOfHex('80')), 'BufferConfigPatch', DEPTH) as Record<string, unknown>;
    const nulled = readSliceValue(new StrictReader(bytesOfHex('8102c0')), 'BufferConfigPatch', DEPTH) as Record<string, unknown>;
    const valued = readSliceValue(new StrictReader(bytesOfHex('81027f')), 'BufferConfigPatch', DEPTH) as Record<string, unknown>;
    // State 1: the outer `None` leaves the key ABSENT.
    expect(Object.hasOwn(empty, 'ttl_ms')).toBe(false);
    // State 2: the key `null` is `Some(None)`.
    expect(Object.hasOwn(nulled, 'ttl_ms')).toBe(true);
    expect(nulled['ttl_ms']).toBe(null);
    // State 3: the key's number is `Some(Some(v))`.
    expect(valued['ttl_ms']).toBe(127);
    // All three states are pairwise distinguishable.
    expect('ttl_ms' in empty).not.toBe('ttl_ms' in nulled);
    expect(nulled['ttl_ms']).not.toBe(valued['ttl_ms']);
    // Each decode re-encodes to its exact oracle frame.
    for (const [value, hex] of [
      [empty, '80'],
      [nulled, '8102c0'],
      [valued, '81027f'],
    ] as const) {
      const writer = new WireWriter();
      writeSliceValue(writer, 'BufferConfigPatch', value, DEPTH);
      expect(hexOf(writer.finish())).toBe(hex);
    }
  });

  it('the tuple-pair member round trips and rejects the wrong pair length', () => {
    // ONE_ENTRY (interner_delta_tests.rs line 9): {0: 3, 1: [[1, "a"]]}.
    const one = readSliceValue(new StrictReader(bytesOfHex('82000301919201a161')), 'InternerDelta', DEPTH) as Record<string, unknown>;
    expect(one['epoch']).toBe(3);
    expect(one['entries']).toEqual([[1, 'a']]);
    const writer = new WireWriter();
    writeSliceValue(writer, 'InternerDelta', one, DEPTH);
    expect(hexOf(writer.finish())).toBe('82000301919201a161');
    // A pair of the wrong length is the `decode` class (oracle line 91:
    // `82 00 03 01 91 91 01` — a 1-element pair).
    expect(() => readSliceValue(new StrictReader(bytesOfHex('82000301919101')), 'InternerDelta', DEPTH))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('the AlterBufferConfigOp repo default fills "main" on decode and canonical re-encode', () => {
    // Standalone regression (buffer_ops_tests.rs:124-140, oracle
    // `alter_buffer_config_repo_default_fills_main_on_decode_and_canonical_reencode`):
    // the `repo` default is a DECODE hole (no `skip_serializing_if`), so a
    // frame WITHOUT member 1 decodes to `repo == "main"` and the canonical
    // re-encode re-inserts it (byte equality against ALTER_MINIMAL).
    //
    // The input `82 00 a1 74 02 80` is {0: "t", 2: {}}: 6 bytes = fixmap(2)
    // header (1) + key 0 / fixstr "t" (3) + key 2 / empty patch map (2);
    // first recount: 1 + 3 + 2 = 6; second recount: 12 hex digits, even.
    const decoded = readSliceValue(new StrictReader(bytesOfHex('8200a1740280')), 'AlterBufferConfigOp', DEPTH) as Record<string, unknown>;
    expect(decoded['alter_buffer_config']).toBe('t');
    expect(decoded['repo']).toBe('main');
    const patch = decoded['patch'] as Record<string, unknown>;
    expect(patch).toEqual({
      max_bytes: null,
      max_entries: null,
    });
    // The canonical re-encode restores member id 1 and equals the existing
    // ALTER_MINIMAL golden (8300a17401a46d61696e0280).
    const writer = new WireWriter();
    writeSliceValue(writer, 'AlterBufferConfigOp', decoded, DEPTH);
    expect(hexOf(writer.finish())).toBe('8300a17401a46d61696e0280');
  });

  it.each([3, 4])('refuses reserved BufferConfigPatch member %i', (id) => {
    const reader = new StrictReader(Uint8Array.of(0x81, id, 0));
    expect(() => readSliceValue(reader, 'BufferConfigPatch', DEPTH)).toThrow(/unknown member/i);
  });

  it('the oracle-pinned reject classes hold through the slice codec', () => {
    // Cites: buffer_config_tests.rs lines 384 (unknown member under
    // deny_unknown_fields), 390 (string where the ttl u64 is expected),
    // 395 (trailing bytes), 405 (string member identifier);
    // interner_delta_tests.rs lines 87 (wrong epoch type), 88-93 (integer
    // array where the entries array of (u64, String) tuples is expected;
    // type mismatch WITHIN a valid two-element tuple also maps through plain
    // serde decode), 91 (pair of the wrong length), 97 (scalar where the
    // struct map is expected).
    //
    // The wrong-entry-type frame `82 00 03 01 91 01` is {0: 3, 1: [1]}:
    // 6 bytes = fixmap(2) header (1) + key 0 / value 3 (2) + key 1 / array(1)
    // / value 1 (3); second recount: 12 hex digits, even.
    //
    // The entry-tuple-wrong-type frame `82 00 03 01 91 92 a1 78 a1 61` is
    // {0: 3, 1: [["x", "a"]]}: the pair length IS a valid two-element tuple
    // (only the element type mismatches — string where the pair's u64 is
    // expected), which still maps through plain serde decode. 10 bytes =
    // fixmap(2) header (1) + key 0 / value 3 (2) + key 1 (1) + array(1) (1)
    // + pair array(2) (1) + fixstr "x" (2) + fixstr "a" (2); second recount:
    // 20 hex digits, even.
    const expectations: Readonly<Record<string, { type: string; kind: string }>> = {
      'reject-buffer-config-patch-unknown-member': { type: 'BufferConfigPatch', kind: 'decode' },
      'reject-buffer-config-patch-ttl-wrong-type': { type: 'BufferConfigPatch', kind: 'decode' },
      'reject-buffer-config-patch-trailing-bytes': { type: 'BufferConfigPatch', kind: 'decode' },
      'reject-buffer-config-patch-string-identifier': { type: 'BufferConfigPatch', kind: 'invalid-identifier' },
      'reject-interner-delta-wrong-epoch-type': { type: 'InternerDelta', kind: 'decode' },
      'reject-interner-delta-wrong-entry-type': { type: 'InternerDelta', kind: 'decode' },
      'reject-interner-delta-entry-tuple-wrong-type': { type: 'InternerDelta', kind: 'decode' },
      'reject-interner-delta-pair-wrong-length': { type: 'InternerDelta', kind: 'decode' },
      'reject-interner-delta-scalar': { type: 'InternerDelta', kind: 'decode' },
    };
    expect(Object.keys(expectations).length).toBe(9);
    for (const [name, expected] of Object.entries(expectations)) {
      const vector = vectors.find((candidate) => candidate.name === name);
      expect(vector?.error, name).toBe(expected.kind);
      expect(vector?.type, name).toBe(expected.type);
      try {
        const reader = new StrictReader(bytesOfHex(vector!.hex));
        readSliceValue(reader, expected.type, DEPTH);
        reader.finish();
        expect.unreachable(`${name} must be rejected`);
      } catch (err) {
        expect(err, name).toBeInstanceOf(WireStrictError);
        expect((err as WireStrictError).kind, name).toBe(expected.kind);
      }
    }
  });
});
