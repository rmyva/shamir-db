/**
 * Round C4f (task #2115) drift/mirror/coverage controls: the regenerated
 * generated-module text equals the committed file (the hand-written
 * `record-id-base58` rows are byte-identical to `generateNestedTables`
 * output), the base58 widening FAILS CLOSED for an unseeded rider, the
 * generated rows carry the exact member facts, and the independent
 * adapter-mirror selection agrees with the generator on the five seeded
 * types.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { ADAPTER_MEMBER_STRUCT_SEEDS, BASE58_MEMBER_STRUCT_SEEDS, C4F_SLICE_ADDITIONS, base58SeedSetsAgree } from '../../../ids/nested-seeds.js';
import { SLICE_STRUCTS, SLICE_ADAPTERS, SLICE_EXT_ENUMS } from '../../../ids/generated/nested.gen.js';
import { DB_RESPONSE_PAYLOAD_FIELDS } from '../../../ids/generated/ids.gen.js';
import { generateNestedTables } from '../../../ids/generate-nested.js';
import { clientSnapshot } from '../../../ids/pinned-member-facts.js';
import { SLICE, memberAdmissible, sliceSelection } from '../../../ids/__tests__/adapter-mirror.js';

/** The part of the snapshot the mutated-snapshot control reads. */
interface SnapshotField {
  readonly wire: string;
  readonly type: string;
  readonly serde?: readonly { readonly name: string; readonly value?: string }[];
}
interface SnapshotType {
  readonly kind?: string;
  readonly fields?: readonly SnapshotField[];
  readonly variants?: readonly { readonly wire: string; readonly shape: string; readonly fields?: readonly SnapshotField[] }[];
}
interface Snapshot {
  readonly types: Record<string, SnapshotType>;
}

const snapshotUrl = new URL(
  // Ten ups: c4f -> rounds -> __tests__ -> wire-dict -> support -> core ->
  // src -> shamir-client-ts -> client -> crates -> the worktree root.
  '../../../../../../../../../../docs/guide-docs/client-server-protocol-spec/wire-dictionary.json',
  import.meta.url,
);
const committedNestedUrl = new URL('../../../ids/generated/nested.gen.ts', import.meta.url);
const snapshot = clientSnapshot(JSON.parse(readFileSync(snapshotUrl, 'utf8')) as Snapshot);
const committedNested = readFileSync(committedNestedUrl, 'utf8');

interface StructFieldRow {
  readonly index: number;
  readonly wire: string;
  readonly type: string;
  readonly option: boolean;
  readonly dv?: unknown;
  readonly serde: readonly (readonly [string] | readonly [string, string])[];
}

function structRow(name: string): { readonly deny: boolean; readonly fields: readonly StructFieldRow[] } {
  // Strict string indexing needs an indexed record view of the (otherwise
  // inferred, partially optional-keyed) generated struct table. The frozen
  // inferred nested table's serde fields are `string[][]`, not field tuples,
  // so the widening goes through `unknown` (runtime shapes are unchanged).
  const table = SLICE_STRUCTS as unknown as Readonly<
    Record<string, { readonly deny: boolean; readonly fields: readonly StructFieldRow[] }>
  >;
  return table[name]!;
}

describe('round C4f controls: the base58 RecordId member widening', () => {
  it('regenerating from the snapshot reproduces the committed nested.gen.ts exactly', () => {
    // The five hand-written rows must be the byte-exact generator output.
    expect(generateNestedTables(snapshot)).toBe(committedNested);
  });

  it('the closed seed list is exactly the six types and agrees with the exact field map', () => {
    expect([...BASE58_MEMBER_STRUCT_SEEDS].sort()).toEqual([
      'CorruptRecordRef',
      'DdlOpStatus',
      'DropIndexOp',
      'QueryResult',
      'RenameIndexOp',
      'SchemaMigrationTarget',
    ]);
    // `QueryResult` joined round C4k remainder: the `QueryResult.op_id`
    // option base58 member (`query_result.rs` 196-203,
    // `record_id_string::option`; the corrupt `id` member rides
    // `CorruptRecordRef`), pinned by the FULL goldens of
    // `query_result_tests.rs` (op_id = `b0` + 16 '1') — reachable through the
    // cursor roots that the integration merge wired in.
    // Audit hardening: the six-name set and the exact parent + field wire +
    // `with` fact + member type map (`BASE58_MEMBER_FIELD_SEEDS`) agree.
    expect(base58SeedSetsAgree()).toBe(true);
  });

  it('the five generated rows carry the exact member facts of the snapshot', () => {
    expect(structRow('SchemaMigrationTarget')).toEqual({
      deny: true,
      fields: [{
        index: 0, wire: 'database_identity', type: 'record-id-base58', option: false,
        serde: [['with', 'crate::wire::record_id_string']],
      }],
    });
    expect(structRow('CorruptRecordRef')).toEqual({
      deny: false,
      fields: [
        { index: 0, wire: 'table', type: 'string', option: false, serde: [] },
        { index: 1, wire: 'id', type: 'record-id-base58', option: false, serde: [['with', 'id_as_base58_string']] },
      ],
    });
    const drop = structRow('DropIndexOp');
    expect(drop.deny).toBe(true);
    expect(drop.fields.map((field) => field.wire)).toEqual([
      'drop_index', 'table', 'repo', 'hmac', 'if_exists', 'request_id',
    ]);
    expect(drop.fields[5]).toEqual({
      index: 5, wire: 'request_id', type: 'record-id-base58', option: true, dv: null,
      serde: [['default'], ['skip_serializing_if', 'Option::is_none'], ['with', 'crate::wire::record_id_string::option']],
    });
    expect(structRow('RenameIndexOp').fields[5]).toEqual({
      index: 5, wire: 'request_id', type: 'record-id-base58', option: true, dv: null,
      serde: [['default'], ['skip_serializing_if', 'Option::is_none'], ['with', 'crate::wire::record_id_string::option']],
    });
    const status = structRow('DdlOpStatus');
    expect(status.deny).toBe(false);
    expect(status.fields.map((field) => [field.wire, field.type])).toEqual([
      ['op_id', 'record-id-base58'], ['kind', 'DdlOpKind'], ['state', 'DdlOpState'],
    ]);
  });

  it('a duplicate pinned wire with a non-base58 type fails closed (audit fix)', () => {
    // A SECOND `database_identity` field of the plain `String` type with no
    // serde facts is not a base58 rider at all — the old per-riders check
    // could not see it. The hardened seed check requires each pinned wire to
    // occur exactly once in the parent's ENTIRE fields list, so the parent is
    // evicted from the regenerated tables and the mirror selection.
    const mutated = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    mutated.types['SchemaMigrationTarget'] = {
      ...mutated.types['SchemaMigrationTarget']!,
      fields: [
        ...(mutated.types['SchemaMigrationTarget']!.fields ?? []),
        { wire: 'database_identity', type: 'String', serde: [] },
      ],
    };
    const regenerated = generateNestedTables(mutated);
    expect(regenerated).not.toBe(committedNested);
    expect(regenerated.includes(`'SchemaMigrationTarget'`)).toBe(false);
    expect(sliceSelection(mutated).has('SchemaMigrationTarget')).toBe(false);
  });

  it('the widening fails closed for an unseeded base58 rider', () => {
    // Give `RenameFunctionOp` (a seeded slice member today, but NOT in the
    // base58 seed list) an extra base58 member: the fail-closed gate must
    // evict it from the regenerated tables instead of admitting the row.
    const mutated = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    mutated.types['RenameFunctionOp'] = {
      ...mutated.types['RenameFunctionOp']!,
      fields: [
        ...(mutated.types['RenameFunctionOp']!.fields ?? []),
        {
          wire: 'request_id',
          type: 'Option<RecordId>',
          serde: [
            { name: 'default' },
            { name: 'skip_serializing_if', value: 'Option::is_none' },
            { name: 'with', value: 'crate::wire::record_id_string::option' },
          ],
        },
      ],
    };
    const regenerated = generateNestedTables(mutated);
    expect(regenerated).not.toBe(committedNested);
    expect(regenerated.includes(`'RenameFunctionOp'`)).toBe(false);
  });

  it('a second base58 member on a seeded struct fails closed (audit fix)', () => {
    // `SchemaMigrationTarget` gains a SECOND base58 member: the exact field
    // seed map pins exactly one rider per seeded parent, so the struct is
    // evicted from the regenerated tables and the mirror selection.
    const mutated = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    mutated.types['SchemaMigrationTarget'] = {
      ...mutated.types['SchemaMigrationTarget']!,
      fields: [
        ...(mutated.types['SchemaMigrationTarget']!.fields ?? []),
        { wire: 'previous_identity', type: 'RecordId', serde: [{ name: 'with', value: 'crate::wire::record_id_string' }] },
      ],
    };
    const regenerated = generateNestedTables(mutated);
    expect(regenerated).not.toBe(committedNested);
    expect(regenerated.includes(`'SchemaMigrationTarget'`)).toBe(false);
    expect(sliceSelection(mutated).has('SchemaMigrationTarget')).toBe(false);
  });

  it('a wrong base58 field name or member form on a seeded struct fails closed (audit fix)', () => {
    // Renaming the pinned field evicts the struct; so does changing the
    // member form (the option adapter on the bare `RecordId` type).
    const renamed = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const target = renamed.types['SchemaMigrationTarget']!;
    renamed.types['SchemaMigrationTarget'] = {
      ...target,
      fields: [{ ...target.fields![0]!, wire: 'identity' }],
    };
    expect(generateNestedTables(renamed).includes(`'SchemaMigrationTarget'`)).toBe(false);
    expect(sliceSelection(renamed).has('SchemaMigrationTarget')).toBe(false);
    const reformed = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const target2 = reformed.types['SchemaMigrationTarget']!;
    reformed.types['SchemaMigrationTarget'] = {
      ...target2,
      fields: [{ ...target2.fields![0]!, type: 'Option<RecordId>' }],
    };
    expect(generateNestedTables(reformed).includes(`'SchemaMigrationTarget'`)).toBe(false);
    expect(sliceSelection(reformed).has('SchemaMigrationTarget')).toBe(false);
  });

  it('an unsupported extra `with` fact on the pinned field fails closed (audit fix)', () => {
    // A valid FIRST `with` fact never masks an unsupported second one: the
    // duplicated fact makes the field a non-rider, and the per-fact `with`
    // check evicts the struct.
    const mutated = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const target = mutated.types['SchemaMigrationTarget']!;
    mutated.types['SchemaMigrationTarget'] = {
      ...target,
      fields: [{ ...target.fields![0]!, serde: [{ name: 'with', value: 'crate::wire::record_id_string' }, { name: 'with', value: 'serde_bytes' }] }],
    };
    expect(generateNestedTables(mutated).includes(`'SchemaMigrationTarget'`)).toBe(false);
    expect(sliceSelection(mutated).has('SchemaMigrationTarget')).toBe(false);
  });

  it('a seeded base58 parent with ZERO riders fails closed (deleted/replaced seed member, audit fix)', () => {
    // A parent in `BASE58_MEMBER_STRUCT_SEEDS` whose seeded member is DELETED
    // or whose type is REPLACED with a plain `String` has no base58 rider at
    // all — the old rider-gated condition skipped the seed check and let
    // `DdlOpStatus` ride its `STRUCT_ORACLE_SEEDS` entry. The hardened gate
    // ALWAYS invokes the exact map check for a seeded parent, so both the
    // generator and the independent mirror exclude it.
    for (const mutate of [
      (fields: readonly SnapshotField[]): readonly SnapshotField[] => fields.filter((field) => field.wire !== 'op_id'),
      (fields: readonly SnapshotField[]): readonly SnapshotField[] =>
        fields.map((field): SnapshotField =>
          field.wire === 'op_id' ? { wire: 'op_id', type: 'String', serde: [] } : field,
        ),
    ]) {
      const mutated = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
      mutated.types['DdlOpStatus'] = {
        ...mutated.types['DdlOpStatus']!,
        fields: mutate(mutated.types['DdlOpStatus']!.fields ?? []),
      };
      const regenerated = generateNestedTables(mutated);
      expect(regenerated).not.toBe(committedNested);
      expect(regenerated.includes(`'DdlOpStatus'`)).toBe(false);
      expect(sliceSelection(mutated).has('DdlOpStatus')).toBe(false);
    }
  });

  it('the independent adapter-mirror selection agrees with the generator', () => {
    for (const name of BASE58_MEMBER_STRUCT_SEEDS) {
      expect(SLICE.has(name), name).toBe(true);
    }
    // `RecordId` itself stays adapter-owned (the bare type is the 16-byte
    // bin form; only the MEMBER form is base58).
    expect(SLICE.has('RecordId')).toBe(false);
    expect(Object.keys(SLICE_ADAPTERS)).toContain('RecordId');
  });

  it('the struct table grew by the five seeded rows and item 2\'s ActivityPage (lower bound, shared tree)', () => {
    // 97 on the base (grammar +3 over 96, round C4d +SchemaMigrationPredecessor)
    // plus the five round C4f rows, item 2's seeded `ActivityPage` and item 4's
    // `StatusRepository`/`OperatorStatus`; sibling rounds grow the same table,
    // so the bound is a lower bound of the merged tree.
    expect(Object.keys(SLICE_STRUCTS).length).toBeGreaterThanOrEqual(105);
  });
});

describe('round C4f item 3 controls: the SelectExpr recursion widening', () => {
  it('the generated ext-enum row carries the exact SelectExpr variant facts', () => {
    interface VariantRow {
      readonly index: number;
      readonly wire: string;
      readonly unit: boolean;
      readonly fields: readonly { readonly index: number; readonly wire: string; readonly type: string; readonly option: boolean; readonly serde: unknown[] }[];
    }
    const table = SLICE_EXT_ENUMS['SelectExpr'] as unknown as {
      readonly deny: boolean;
      readonly variants: readonly VariantRow[];
    };
    expect(table.deny).toBe(true);
    expect(table.variants.map((variant) => [variant.index, variant.wire, variant.unit])).toEqual([
      [0, 'add', false], [1, 'sub', false], [2, 'mul', false], [3, 'div', false],
      [4, 'field', false], [5, 'literal', false],
    ]);
    // The recursive Box<SelectExpr> members carry the SLICE tag, the Field
    // member the FieldPath alias tag, the Literal member the slice enum tag.
    expect(table.variants[0]!.fields.map((field) => [field.index, field.wire, field.type])).toEqual([
      [0, 'left', 'SelectExpr'], [1, 'right', 'SelectExpr'],
    ]);
    expect(table.variants[4]!.fields.map((field) => [field.wire, field.type])).toEqual([['path', 'string-array']]);
    expect(table.variants[5]!.fields.map((field) => [field.wire, field.type])).toEqual([['value', 'SelectExprValue']]);
  });

  it('the Box widening fails closed for any other Box member (exact SelectExpr member text only)', () => {
    // Give the seeded ext enum `GroupRef` a recursive `Box<GroupRef>`
    // member: only the EXACT `Box<SelectExpr>` member type text is admitted,
    // so the whole seeded enum must drop OUT of the regenerated tables
    // instead of gaining a general Box rule.
    const mutated = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    (mutated.types['GroupRef'] as unknown as { variants: { wire: string; shape: string; fields?: SnapshotField[] }[] }).variants[0] = {
      wire: 'name',
      shape: 'struct',
      fields: [{ wire: 'name', type: 'Box<GroupRef>', serde: [] }],
    };
    const regenerated = generateNestedTables(mutated);
    expect(regenerated).not.toBe(committedNested);
    expect(regenerated.includes(`'GroupRef'`)).toBe(false);
  });

  it('the exact Box<SelectExpr> rider is seed-gated: a mutated GroupRef variant carrying it is evicted', () => {
    // The recursive `Box<SelectExpr>` member type IS admitted by the exact
    // type rule — but only through the closed `EXT_ENUM_VARIANT_FORM_SEEDS`
    // enum+variant seed set (`SelectExpr::{add,sub,mul,div}` only). Mutate
    // the seeded ext enum `GroupRef` so its variant carries exactly
    // `Box<SelectExpr>`: the member would pass `memberTag`, but `GroupRef`
    // has NO seed key, so the fail-closed gate must evict it from the
    // regenerated tables instead of gaining selection.
    const mutated = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    (mutated.types['GroupRef'] as unknown as { variants: { wire: string; shape: string; fields?: SnapshotField[] }[] }).variants[0] = {
      wire: 'name',
      shape: 'struct',
      fields: [{ wire: 'inner', type: 'Box<SelectExpr>', serde: [] }],
    };
    const regenerated = generateNestedTables(mutated);
    expect(regenerated).not.toBe(committedNested);
    expect(regenerated.includes(`'GroupRef'`)).toBe(false);
  });

  it('the exact SelectExpr Box member stays admitted on the seeded enum', () => {
    // The pinned recursion itself is untouched: regenerating the UNMUTATED
    // snapshot admits `SelectExpr` (whose Add/Sub/Mul/Div variants carry the
    // exact `Box<SelectExpr>` member and hold the four seed keys).
    expect(generateNestedTables(snapshot)).toBe(committedNested);
    expect(committedNested.includes(`'SelectExpr'`)).toBe(true);
  });

  it('the independent adapter-mirror selection admits SelectExpr through the same gate', () => {
    expect(SLICE.has('SelectExpr'), 'SelectExpr').toBe(true);
    // The mirror admits the exact member type and nothing else Box-shaped.
    expect(memberAdmissible({ wire: 'left', type: 'Box<SelectExpr>', serde: [] }, SLICE)).toBe(true);
    expect(memberAdmissible({ wire: 'inner', type: 'Box<GroupRef>', serde: [] }, SLICE)).toBe(false);
    expect(memberAdmissible({ wire: 'inner', type: 'Box<Filter>', serde: [] }, SLICE)).toBe(false);
  });

  it('Option<Box<SelectExpr>> on a seeded SelectExpr variant fails closed (audit fix)', () => {
    // The exact rule admits ONLY the raw `Box<SelectExpr>` member type on
    // the pinned `left`/`right` fields: the option-wrapped recursion on the
    // seeded `add` variant evicts `SelectExpr` from the regenerated tables
    // and from the independent mirror selection.
    const mutated = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const variants = mutated.types['SelectExpr']!.variants!.map((variant) =>
      variant.wire === 'add'
        ? { ...variant, fields: [{ ...variant.fields![0]!, type: 'Option<Box<SelectExpr>>' }, variant.fields![1]!] }
        : variant,
    );
    mutated.types['SelectExpr'] = { ...mutated.types['SelectExpr']!, variants };
    const regenerated = generateNestedTables(mutated);
    expect(regenerated).not.toBe(committedNested);
    expect(regenerated.includes(`'SelectExpr'`)).toBe(false);
    expect(sliceSelection(mutated).has('SelectExpr')).toBe(false);
  });

  it('a non-Box widened member on a seeded SelectExpr variant fails closed (audit fix)', () => {
    // A seeded arithmetic variant carries ONLY the pinned Box members: a
    // bare (non-Box) recursive member on `mul` evicts `SelectExpr` too.
    const mutated = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const variants = mutated.types['SelectExpr']!.variants!.map((variant) =>
      variant.wire === 'mul'
        ? { ...variant, fields: [{ ...variant.fields![0]!, type: 'SelectExpr' }, variant.fields![1]!] }
        : variant,
    );
    mutated.types['SelectExpr'] = { ...mutated.types['SelectExpr']!, variants };
    const regenerated = generateNestedTables(mutated);
    expect(regenerated).not.toBe(committedNested);
    expect(regenerated.includes(`'SelectExpr'`)).toBe(false);
    expect(sliceSelection(mutated).has('SelectExpr')).toBe(false);
  });

  it('a deleted seeded arithmetic variant fails closed (enum completeness, audit fix)', () => {
    // Zero-trust completeness over the closed `EXT_ENUM_BOX_MEMBER_SEEDS`
    // keys: deleting a seeded `SelectExpr` arithmetic variant must evict
    // `SelectExpr` from the regenerated tables and the mirror selection —
    // the per-variant gate alone never sees a MISSING seed key.
    const mutated = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    mutated.types['SelectExpr'] = {
      ...mutated.types['SelectExpr']!,
      variants: mutated.types['SelectExpr']!.variants!.filter((variant) => variant.wire !== 'mul'),
    };
    const regenerated = generateNestedTables(mutated);
    expect(regenerated).not.toBe(committedNested);
    expect(regenerated.includes(`'SelectExpr'`)).toBe(false);
    expect(sliceSelection(mutated).has('SelectExpr')).toBe(false);
  });

  it('a seeded arithmetic variant mutated to unit fails closed (enum completeness, audit fix)', () => {
    // Same completeness gate, shape direction: mutating a seeded arithmetic
    // variant (`div`) to a unit variant removes the struct-shape seed target,
    // so `SelectExpr` fails closed in both the generator and the mirror.
    const mutated = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    mutated.types['SelectExpr'] = {
      ...mutated.types['SelectExpr']!,
      variants: mutated.types['SelectExpr']!.variants!.map((variant) =>
        variant.wire === 'div' ? { wire: 'div', shape: 'unit' } : variant,
      ),
    };
    const regenerated = generateNestedTables(mutated);
    expect(regenerated).not.toBe(committedNested);
    expect(regenerated.includes(`'SelectExpr'`)).toBe(false);
    expect(sliceSelection(mutated).has('SelectExpr')).toBe(false);
  });

  it('a seeded SelectExpr arithmetic variant missing its right member fails closed (audit fix)', () => {
    // Zero-trust completeness: a seeded arithmetic variant must carry the
    // EXACT complete `left`/`right` member set. Deleting `right` from the
    // seeded `add` variant leaves only `left` — which would pass the
    // per-member gate alone — so the completeness gate must evict
    // `SelectExpr` from the regenerated tables and the mirror selection.
    const mutated = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const variants = mutated.types['SelectExpr']!.variants!.map((variant) =>
      variant.wire === 'add'
        ? { ...variant, fields: [variant.fields![0]!] }
        : variant,
    );
    mutated.types['SelectExpr'] = { ...mutated.types['SelectExpr']!, variants };
    const regenerated = generateNestedTables(mutated);
    expect(regenerated).not.toBe(committedNested);
    expect(regenerated.includes(`'SelectExpr'`)).toBe(false);
    expect(sliceSelection(mutated).has('SelectExpr')).toBe(false);
  });

  it('SelectExpr mutated to ALL-UNIT variants fails closed (named → all-unit bypass, audit fix)', () => {
    // The generic all-unit enum selection branch runs BEFORE the ext-enum
    // admissibility: without the generic closed `EXT_ENUM_BOX_MEMBER_SEEDS`
    // key completeness in front of it, mutating the four seeded arithmetic
    // variants to unit shapes would admit `SelectExpr` into `SLICE_ENUMS`.
    // Both the generator output and the mirror selection must exclude it.
    // Completeness over ALL SIX seed variants: mutating every variant
    // (`add`, `sub`, `mul`, `div`, `field`, `literal`) to a unit shape
    // removes every struct-shape seed target, so `SelectExpr` fails closed
    // in both the generator and the mirror — and the enum would ride the
    // generic all-unit branch without the completeness gate.
    const mutated = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    mutated.types['SelectExpr'] = {
      ...mutated.types['SelectExpr']!,
      variants: mutated.types['SelectExpr']!.variants!.map((variant) =>
        ['add', 'sub', 'mul', 'div', 'field', 'literal'].includes(variant.wire)
          ? { wire: variant.wire, shape: 'unit' }
          : variant,
      ),
    };
    // The mutation really produces an ALL-UNIT variant list (so the enum
    // would ride the generic all-unit branch without the completeness gate).
    expect(mutated.types['SelectExpr']!.variants!.every((variant) => variant.shape === 'unit')).toBe(true);
    const regenerated = generateNestedTables(mutated);
    expect(regenerated).not.toBe(committedNested);
    expect(regenerated.includes(`'SelectExpr'`)).toBe(false);
    expect(sliceSelection(mutated).has('SelectExpr')).toBe(false);
  });

  it('SchemaMigrationTarget stays the only C4F addition; SchemaMigrationStatusRequest rides it from round C4j', () => {
    // Item 1 closure: `SchemaMigrationTarget` enters the C4F addition gate.
    // Round C4j (task #2137) then admits the snapshot request
    // `SchemaMigrationStatusRequest` itself, whose exact standalone bytes
    // are now explicitly pinned: the `STATUS_NUMERIC` payload (bytes 2..
    // of `schema_migration_admin_op_tests.rs` lines 158-163, asserted
    // 184-190) plus the direct deny_unknown_fields reject frames
    // (payload bytes 2.. of lines 279-287).
    expect([...C4F_SLICE_ADDITIONS].sort()).toEqual(['SchemaMigrationTarget', 'StatusRepository']);
    expect(generateNestedTables(snapshot)).toBe(committedNested);
    expect(committedNested.includes(`'SchemaMigrationStatusRequest'`)).toBe(true);
    expect(SLICE.has('SchemaMigrationStatusRequest')).toBe(true);
    expect(sliceSelection(snapshot).has('SchemaMigrationStatusRequest')).toBe(true);
    for (const rider of ['SchemaMigrationApplyRequest', 'SchemaMigrationPlanRequest', 'SchemaMigrationStatusResult']) {
      expect(SLICE.has(rider), rider).toBe(false);
    }
  });
});

describe('round C4f item 4 controls: the status-side admission', () => {
  it('the adapter-membership parent seed is exactly StatusRepository and the addition gate is closed', () => {
    // Round C4hi (merged) seeds six more adapter-riding structs next to the
    // first entry `StatusRepository`. Round C4j adds `SetOp`/`UpdateOp`/
    // `InsertOp`; round C4j2 adds the two closed-value-validator structs
    // `ConstraintsDto`/`CreateIndexOp` (constraints_dto_wire_tests.rs,
    // create_index_op_tests.rs 204-282); round C4k remainder adds the five
    // cursor/DDL-closure structs `AddSchemaRuleOp`/`CreateTableOp`/
    // `SetTableSchemaOp`/`ReadQuery`/`QueryResult` (oracle f1ec38025 pins
    // their full reached shapes; `QueryResult` rides the cursor roots —
    // Round numeric-fktsgen adds `ReactiveError` (it rides the adapter-owned
    // `WireFault` member) — 17 seeds in total (`SubscriptionSource` left for
    // the C4m ADAPTER family: the custom numeric codec is not an
    // adapter-membership parent).
    expect([...ADAPTER_MEMBER_STRUCT_SEEDS].sort()).toEqual([
      'AddSchemaRuleOp',
      'AlterRepoOp',
      'CallOp',
      'ConstraintsDto',
      'CreateIndexOp',
      'CreateRepoOp',
      'CreateTableOp',
      'DeleteOp',
      'GroupBy',
      'InsertOp',
      'QueryResult',
      'ReactiveError',
      'ReadQuery',
      'SetOp',
      'SetTableSchemaOp',
      'StatusRepository',
      'UpdateOp',
    ]);
    expect([...C4F_SLICE_ADDITIONS].sort()).toEqual(['SchemaMigrationTarget', 'StatusRepository']);
    // The first entry admits the parent THROUGH the gate; the other
    // adapter-riding parents stay out (fail-closed).
    expect(sliceSelection(snapshot).has('StatusRepository'), 'StatusRepository').toBe(true);
    for (const rider of ['Cond', 'FilterExpr']) {
      expect(sliceSelection(snapshot).has(rider), rider).toBe(false);
    }
  });

  it('OperatorStatus is seeded only through the addition-gated STRUCT_ORACLE_SEEDS entry', () => {
    // `OperatorStatus` closes over the C4F addition `StatusRepository`
    // (a widened fact of this round), so it joins only through its
    // `STRUCT_ORACLE_SEEDS` entry (the pinned root-oracle sample
    // `response_tests.rs` lines 72-107 / 353-358; see `../nested-seeds.ts`).
    expect(SLICE.has('OperatorStatus'), 'OperatorStatus').toBe(true);
    // The generated struct rows carry the exact snapshot member facts.
    expect(structRow('StatusRepository')).toEqual({
      deny: false,
      fields: [
        { index: 0, wire: 'db', type: 'string', option: false, serde: [] },
        { index: 1, wire: 'repo', type: 'string', option: false, serde: [] },
        { index: 2, wire: 'effective', type: 'DurabilityOverride', option: false, serde: [] },
        { index: 3, wire: 'stored', type: 'DurabilityOverride', option: true, serde: [] },
        { index: 4, wire: 'wal', type: 'StatusWal', option: false, serde: [] },
      ],
    });
    expect(structRow('OperatorStatus')).toEqual({
      deny: false,
      fields: [
        { index: 0, wire: 'server_version', type: 'string', option: false, serde: [] },
        { index: 1, wire: 'format_epoch', type: 'u64', option: false, serde: [] },
        { index: 2, wire: 'stamp_outcome', type: 'StatusStampOutcome', option: false, serde: [] },
        { index: 3, wire: 'uptime_ms', type: 'u64', option: false, serde: [] },
        { index: 4, wire: 'role', type: 'StatusRole', option: false, serde: [] },
        { index: 5, wire: 'node_id', type: 'string', option: true, serde: [] },
        { index: 6, wire: 'replication', type: 'StatusReplication', option: false, vec: true, serde: [] },
        { index: 7, wire: 'repositories', type: 'StatusRepository', option: false, vec: true, serde: [] },
      ],
    });
    // The root `status` variant joins because every nested helper member is
    // in the slice or adapter-owned: `DB_RESPONSE_PAYLOAD_FIELDS` gained the
    // exact generator row.
    expect({ ...DB_RESPONSE_PAYLOAD_FIELDS }['status']).toEqual([
      { index: 0, wire: 'status', type: 'OperatorStatus', option: false, serde: [] },
    ]);
  });

  it('the struct table grew to at least 105 rows on this tree (lower bound, shared tree)', () => {
    // 103 after items 1-2 (base +5 base58 structs + ActivityPage) plus the
    // two item-4 rows `StatusRepository`/`OperatorStatus`; sibling rounds
    // grow the same table, so the bound stays a lower bound of the merged
    // tree.
    expect(Object.keys(SLICE_STRUCTS).length).toBeGreaterThanOrEqual(105);
  });
});
