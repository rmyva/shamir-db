/**
 * INDEPENDENT mirror controls for the round C4gh slice additions (task
 * #2030, round C4gh): the closed covered set versus the seed lists, the
 * contiguous `0..n-1` row indices of the new generated entries, the
 * mutated-snapshot drift controls, and the blocked-types-out controls.
 * This file is intentionally separate from `ids-drift.test.ts` (which is at
 * its 1000-line budget) and re-derives its expectations from the committed
 * tables and the snapshot, never from the generator's seed lists.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { generateNestedTables } from '../generate-nested.js';
import { clientSnapshot } from '../pinned-member-facts.js';
import { DB_REQUEST_PAYLOAD_ENUMS, DB_RESPONSE_PAYLOAD_ENUMS } from '../generated/ids.gen.js';
import { SLICE_ADAPTERS, SLICE_ENUMS, SLICE_EXT_ENUMS, SLICE_NEWTYPES, SLICE_STRUCTS } from '../generated/nested.gen.js';
import { WireStrictError, type WireStrictErrorKind } from '../../primitives/errors.js';
import { StrictReader } from '../../primitives/reader.js';
import { readSliceValue } from '../../root/nested.js';

/** The part of the snapshot the controls read. */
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
  readonly verdict?: string;
  readonly impl?: string;
  readonly serde?: readonly { readonly name: string; readonly value?: string }[];
  readonly variants?: readonly SnapshotVariant[];
  readonly fields?: readonly SnapshotField[];
}
interface Snapshot {
  readonly types: Record<string, SnapshotType>;
}

const snapshotUrl = new URL(
  '../../../../../../../../../docs/guide-docs/client-server-protocol-spec/wire-dictionary.json',
  import.meta.url,
);
const committedNestedUrl = new URL('../generated/nested.gen.ts', import.meta.url);

const snapshot = clientSnapshot(JSON.parse(readFileSync(snapshotUrl, 'utf8')) as Snapshot);
const committedNested = readFileSync(committedNestedUrl, 'utf8');

/** Row shape of a generated member table entry. */
interface MemberRow {
  readonly index: number;
  readonly wire: string;
  readonly type: string;
  readonly option: boolean;
  readonly dv?: unknown;
}

/** The CLOSED round C4gh seed lists (independent restatement, not an import). */
const C4GH_EXT_ENUM_SEEDS = ['At', 'DdlOpKind', 'DdlOpState', 'PurgeScope', 'SubAction'] as const;
const C4GH_STRUCT_SEEDS = [
  'OrderBy',
  'OrderByItem',
  'ChgrpOp',
  'ChmodOp',
  'ChownOp',
  'PurgeHistoryOp',
  'AlterSubscriptionOp',
] as const;

/** Round C4d INDEPENDENT root-qualified enum-payload seed mirror (an
 * independent literal, not an import): keys are `<root>:<wire>` because the
 * same-named `repl` variant exists on BOTH roots; only the `DbRequest` one
 * joins the generated payload-enum table. */
const ROOT_ENUM_PAYLOAD_SEEDS = ['DbRequest:repl', 'DbResponse:repl'] as const;

/** Round C4hi MEMBER-LEVEL `Vec<FieldPath>` pair seeds (independent
 * restatement, not an import): the CLOSED set of exact
 * `${typeName}.${field.wire}` keys whose membership rides the exact
 * `Vec<FieldPath>` widening (`FieldPath = Vec<String>`,
 * `read/core/field_path.rs:2`; oracle `group_by_tests.rs` lines 17, 21,
 * 26-29, 94-96). A type-wide seed alone would NOT pin this. */
const VEC_FIELD_PATH_PAIR_SEEDS = ['GroupBy.fields'] as const;

/** Round C4j2 MEMBER-LEVEL `Vec<Vec<String>>` pair seeds (independent
 * restatement, not an import): the CLOSED set of exact
 * `${typeName}.${field.wire}` keys whose membership rides the exact
 * `Vec<Vec<String>>` widening (`create_index_op_tests.rs` MINIMAL_NUMERIC
 * 92-103 pins the `fields` grammar `02 91 91 a1 61`, FULL_NUMERIC 139-162
 * pins `include`). A type-wide seed alone would NOT pin this. */
const VEC_VEC_STRING_PAIR_SEEDS = ['CreateIndexOp.fields', 'CreateIndexOp.include'] as const;

/** Types that must stay OUT of every generated table (blocked, report-only).
 * Append-only merge: round C4hi's seven entries stay listed; the promoted
 * ones are moved into the closed `C4HI_PROMOTED_TYPES` list below rather
 * than deleted from this list. */
const BLOCKED_TYPES = [
  // Round C4k remainder (task #2030) ADMITTED `Temporal` and `ReadQuery`:
  // oracle f1ec38025 pins their full reached shapes (`read_query_tests.rs`
  // 21-432 pins the `Temporal` frames and the ReadQuery goldens; the
  // `c4k-mirror.test.ts` mirror pins both IN). They left this list — see
  // the C4K_PROMOTED_TYPES positive check below.
  'GroupBy', // `Vec<FieldPath>` member has no admissible seeded generator rule / exact GroupBy oracle (brief #2113: optional GroupBy only after items 1-4 with exact oracle)
  'DeleteOp', // Filter and TableRef members are adapter-owned, but no struct seed is provided for adapter-riding parents (and no parent/oracle admission this round)
  'SubscriptionSource', // Filter and TableRef members are adapter-owned, but no struct seed is provided for adapter-riding parents (and no parent/oracle admission this round)
  'CallOp', // FilterValue field is adapter-owned but parent struct not seeded (empty ADAPTER_MEMBER_STRUCT_SEEDS); optional promotion not reached
  // Round C4f (task #2115) admits `CorruptRecordRef` (base58 `RecordId`
  // member, seeded); it left this blocked list.
  'ByteBuf', // sibling adapter-owned hand-written type
  'CreateRepoOp', // needs `DurabilityOverride` (sibling adapter)
  'AlterRepoOp', // needs `DurabilityOverride` (sibling adapter)
  // Round grammar (task #2114) admits the three double-option / tuple-pair
  // types (`BufferConfigPatch`, `AlterBufferConfigOp`, `InternerDelta`);
  // they left this blocked list. Round C4hi admits the six adapter-riding
  // structs and the `ByteBuf` adapter; see `C4HI_PROMOTED_TYPES` below.
  // Round C4f (task #2115) admits `DdlOpStatus` (base58 `RecordId` member +
  // the C4gh-additions closure, both seeded); it left this blocked list.
  // Round C4j (task #2137) admits `SchemaMigrationStatusRequest` (its exact
  // bytes are the STATUS_NUMERIC payload, bytes 2..,
  // `schema_migration_admin_op_tests.rs` lines 158-163, asserted 184-190;
  // seeded in `STRUCT_ORACLE_SEEDS`); it left this blocked list.
  // Round C4j2 (task #2140): `Select` closes over the newly seeded
  // `SelectItem` ext enum and `ReadQuery` over `Pagination` — the round's
  // own slice additions are widened facts (`C4J2_SLICE_ADDITIONS` in
  // `../pinned-member-facts.ts`), so an unseeded rider fails closed: no
  // converted exact-byte struct oracle pins either. Round C4k (task #2030,
  // prompt 277) first SEEDED `Select` and ADMITTED it when the owner
  // budget decision moved the derived `SLICE_DEPTH_BUDGET` 4 -> 5; the
  // C4k remainder then ADMITTED `ReadQuery` too (oracle f1ec38025 pins
  // `Temporal`, the three skip predicates and `default_select` byte for
  // byte in `read_query_tests.rs` 21-432) — both left this blocked list
  // (the `c4k-mirror.test.ts` mirror pins them IN).
] as const;

/** Round C4k promotion list (closed, APPENDED after the blocked list per
 * append-only merge, mirroring `C4HI_PROMOTED_TYPES`): the round C4k
 * remainder types that left `BLOCKED_TYPES` — each now has its own exact
 * byte oracle (read_query_tests.rs 21-432, query_result_tests.rs 44-279,
 * the three DDL-op oracles) and is IN every generated table. The positive
 * control names each admitted type, so a silent skip is impossible. */
const C4K_PROMOTED_TYPES = [
  'Temporal',
  'ReadQuery',
  'QueryResult',
  'AddSchemaRuleOp',
  'CreateTableOp',
  'SetTableSchemaOp',
] as const;

/** Round C4hi promotion list (closed, APPENDED after the blocked list per
 * append-only merge): the six adapter-riding structs plus the `ByteBuf`
 * adapter that round C4hi moved OUT of effective blocking — each now has
 * its own converted exact-byte oracle and its own closed seed entry
 * (`STRUCT_ORACLE_SEEDS` + `ADAPTER_MEMBER_STRUCT_SEEDS` +, for `ByteBuf`,
 * `ADAPTER_ORACLE_SEEDS`). The blocked control branches on this list. */
const C4HI_PROMOTED_TYPES = [
  'GroupBy',
  'DeleteOp',
  'SubscriptionSource',
  'CallOp',
  'ByteBuf',
  'CreateRepoOp',
  'AlterRepoOp',
] as const;

describe('round C4gh slice additions: closed covered set', () => {
  it('the round additions are exactly the closed seed lists, in the generated tables', () => {
    const extKeys = Object.keys(SLICE_EXT_ENUMS);
    const structKeys = Object.keys(SLICE_STRUCTS);
    for (const name of C4GH_EXT_ENUM_SEEDS) {
      expect(extKeys, name).toContain(name);
      expect(snapshot.types[name]!.kind, name).toBe('enum');
    }
    for (const name of C4GH_STRUCT_SEEDS) {
      expect(structKeys, name).toContain(name);
      expect(snapshot.types[name]!.kind, name).toBe('struct');
    }
    // No other type joined via the round: the previous ext-enum keys plus
    // exactly the five seeds, and the struct table grew by exactly seven
    // (the grammar round adds its own three, pinned in
    // `__tests__/grammar-controls.test.ts`).
    // Append-only union: compare only this baseline's subset of the global
    // externally-tagged-enum keys so sibling-round additions (e.g. C4f's
    // oracle-pinned enums) don't break the C4gh baseline order pin.
    const C4GH_BASELINE_EXT_KEYS = new Set([
      'ReplRequest',
      'ActivityRow',
      'ResourceRef',
      'GroupRef',
      'VisibilityState',
      'VisibilityWait',
      // Round C4j2: `SelectItem` joins in snapshot key order (snapshot
      // index 165, between `VisibilityWait` and `SelectExpr`).
      'SelectItem',
      'SelectExpr', // round C4f item 3
      'SelectExprValue',
      'AggregateField',
      // Round C4j2: `Pagination` joins in snapshot key order (snapshot
      // index 231, between `AggregateField` and `At`).
      'Pagination',
      ...C4GH_EXT_ENUM_SEEDS,
      'NumDto',
      'ListOp',
      'SubAction',
    ]);
    expect(extKeys.filter((name) => C4GH_BASELINE_EXT_KEYS.has(name))).toEqual([
      'ReplRequest',
      'ActivityRow',
      'ResourceRef',
      'GroupRef',
      'VisibilityState',
      'VisibilityWait',
      // Round C4j2 (task #2140): `SelectItem` joins in snapshot key order
      // (index 165, between `VisibilityWait` (156) and `SelectExpr` (177);
      // `pagination_tests.rs` 65-380 / `select_item_tests.rs` 109-617).
      'SelectItem',
      // Round C4f item 3: `SelectExpr` joins in snapshot key order (index
      // 79, between `VisibilityWait` and `SelectExprValue`); the recursive
      // `Box<SelectExpr>` member rides the exact-type rule (see
      // `../nested-seeds.ts`).
      'SelectExpr',
      'SelectExprValue',
      'AggregateField',
      // Round C4j2 (task #2140): `Pagination` joins in snapshot key order
      // (index 231, between `AggregateField` (222) and `At` (240)).
      'Pagination',
      ...C4GH_EXT_ENUM_SEEDS.filter((n) => n !== 'SubAction'),
      'NumDto',
      'ListOp',
      'SubAction',
    ]);
    // Round C4f (task #2115) grows the struct table by five seeded rows
    // (`SchemaMigrationTarget`, `DdlOpStatus`, `DropIndexOp`,
    // `RenameIndexOp`, `CorruptRecordRef`) plus item 2's `ActivityPage` and
    // item 4's `StatusRepository`/`OperatorStatus`; the sibling rounds grow
    // it further, so the shared-file total is a LOWER BOUND of this tree.
    expect(structKeys.length).toBeGreaterThanOrEqual(117); // grammar +3 (96), round C4d +SchemaMigrationPredecessor (97), round C4f +5 +ActivityPage +StatusRepository +OperatorStatus (105), round C4hi +6 (111), round C4j +UpdateOp +UpdateSelect +SchemaMigrationStatusRequest (114; the regenerated tables keep InsertOp OUT of the slice, owner admission pending), round C4k +Select (115), round 373 +InsertConflict (`InsertOp.on_conflict` closure)
  });

  it('the DbRequest and DbResponse repl seeds pin their generated payload-enum tables (round C4l)', () => {
    // Root-qualified literals are independent per root; both repl variants are seeded.
    expect([...ROOT_ENUM_PAYLOAD_SEEDS]).toEqual(['DbRequest:repl', 'DbResponse:repl']);
    expect({ ...DB_REQUEST_PAYLOAD_ENUMS }).toEqual(
      Object.fromEntries(ROOT_ENUM_PAYLOAD_SEEDS.filter((key) => key.startsWith('DbRequest:')).map((key) => [key.slice('DbRequest:'.length), 'ReplRequest'])),
    );
    expect(DB_RESPONSE_PAYLOAD_ENUMS).toEqual({ repl: 'ReplResponse' });
    expect(ROOT_ENUM_PAYLOAD_SEEDS.some((key) => key.startsWith('DbResponse:'))).toBe(true);
    const responseRootVariant = snapshot.types['DbResponse']!.variants!.find((candidate) => candidate.wire === 'repl')!;
    expect(responseRootVariant.shape).toBe('newtype');
    expect(responseRootVariant.fields![0]!.type).toBe('ReplResponse');
    // Mirror of the generator's external-not-all-unit gate: each seeded key
    // names a NEWTYPE variant whose inner type is a slice enum that is
    // EXTERNALLY TAGGED (no enum-level `flatten`) and has at least one
    // non-unit variant — an already-selected ALL-UNIT enum never joins.
    for (const key of ROOT_ENUM_PAYLOAD_SEEDS.filter((seed) => seed.startsWith('DbRequest:'))) {
      const root = key.slice(0, key.indexOf(':'));
      const wire = key.slice(key.indexOf(':') + 1);
      const variant = snapshot.types[root]!.variants!.find((candidate) => candidate.wire === wire)!;
      expect(variant.shape, key).toBe('newtype');
      const inner = snapshot.types[variant.fields![0]!.type]!;
      expect(inner.kind, key).toBe('enum');
      expect((inner.serde ?? []).some((fact) => fact.name === 'flatten'), key).toBe(false);
      expect((inner.variants ?? []).some((candidate) => candidate.shape !== 'unit'), key).toBe(true);
    }
  });

  it('the blocked types stay out of every generated table', () => {
    const allKeys = [
      ...Object.keys(SLICE_ENUMS),
      ...Object.keys(SLICE_EXT_ENUMS),
      ...Object.keys(SLICE_NEWTYPES),
      ...Object.keys(SLICE_STRUCTS),
      // The adapter table too: the C4hi-promoted `ByteBuf` lives there.
      ...Object.keys(SLICE_ADAPTERS),
    ];
    for (const name of BLOCKED_TYPES) {
      if ((C4HI_PROMOTED_TYPES as readonly string[]).includes(name)) {
        // Round C4hi promotion branch: these names are no longer blocked —
        // each must be PRESENT in every generated table instead.
        expect(allKeys, name).toContain(name);
        expect(committedNested.includes(`'${name}'`), name).toBe(true);
        continue;
      }
      expect(allKeys, name).not.toContain(name);
      expect(committedNested.includes(`'${name}'`), name).toBe(false);
    }
    // The promotion list itself is closed and every promoted name IS in the
    // committed tables (redundant pin against accidental list edits).
    expect(C4HI_PROMOTED_TYPES.length).toBe(7);
    for (const name of C4HI_PROMOTED_TYPES) {
      expect(allKeys, name).toContain(name);
    }
  });

  it('round C4k promotion: each admitted type is NAMED and IN every generated table', () => {
    // Explicit C4k promotion mirror (the positive counterpart of the
    // blocked-types-out control above): every admitted type is named
    // literally, so removing a name from `BLOCKED_TYPES` without admitting
    // it here would be a silent skip, which this control refuses.
    expect([...C4K_PROMOTED_TYPES]).toEqual([
      'Temporal',
      'ReadQuery',
      'QueryResult',
      'AddSchemaRuleOp',
      'CreateTableOp',
      'SetTableSchemaOp',
    ]);
    const allKeys = [
      ...Object.keys(SLICE_ENUMS),
      ...Object.keys(SLICE_EXT_ENUMS),
      ...Object.keys(SLICE_NEWTYPES),
      ...Object.keys(SLICE_STRUCTS),
      ...Object.keys(SLICE_ADAPTERS),
    ];
    for (const name of C4K_PROMOTED_TYPES) {
      expect(allKeys, name).toContain(name);
      expect(committedNested.includes(`'${name}'`), name).toBe(true);
    }
  });
});

describe('round C4gh slice additions: contiguous rows read from the snapshot', () => {
  it('every new externally tagged enum table has variant indices 0..n-1 in declaration order', () => {
    for (const name of C4GH_EXT_ENUM_SEEDS) {
      const table = SLICE_EXT_ENUMS[name]!;
      const variants = snapshot.types[name]!.variants!;
      expect(table.variants.length, name).toBe(variants.length);
      table.variants.forEach((variant, index) => {
        expect(variant.index, `${name}[${index}]`).toBe(index);
        expect(variant.wire, `${name}[${index}].wire`).toBe(variants[index]!.wire);
        expect(variant.unit, `${name}[${index}].unit`).toBe(variants[index]!.shape === 'unit');
        const fields = variant.unit ? [] : variants[index]!.fields ?? [];
        expect(variant.fields.length, `${name}[${index}].fields`).toBe(fields.length);
        variant.fields.forEach((row, fieldIndex) => {
          const payloadRow = row as unknown as MemberRow;
          expect(payloadRow.index, `${name}[${fieldIndex}]`).toBe(fieldIndex);
          expect(payloadRow.wire, `${name}[${fieldIndex}].wire`).toBe(fields[fieldIndex]!.wire);
          expect(payloadRow.option, `${name}[${fieldIndex}].option`).toBe(
            /^Option<.+>$/.test(fields[fieldIndex]!.type),
          );
        });
      });
    }
  });

  it('every new struct member table has declaration indices 0..n-1 and snapshot wire names', () => {
    for (const name of C4GH_STRUCT_SEEDS) {
      const table = SLICE_STRUCTS[name]!;
      const fields = snapshot.types[name]!.fields!;
      expect(table.fields.length, name).toBe(fields.length);
      table.fields.forEach((row, index) => {
        const payloadRow = row as unknown as MemberRow;
        expect(payloadRow.index, `${name}[${index}]`).toBe(index);
        expect(payloadRow.wire, `${name}[${index}].wire`).toBe(fields[index]!.wire);
        expect(payloadRow.option, `${name}[${index}].option`).toBe(
          /^Option<.+>$/.test(fields[index]!.type),
        );
        const hasDefault = (fields[index]!.serde ?? []).some((fact) => fact.name === 'default');
        expect(payloadRow.dv !== undefined, `${name}[${index}].dv`).toBe(hasDefault);
      });
    }
  });

  it('the OrderByItem FieldPath alias member is the string-array tag', () => {
    const field = SLICE_STRUCTS['OrderByItem']!.fields[0] as unknown as MemberRow & { type: string };
    expect(snapshot.types['OrderByItem']!.fields![0]!.type).toBe('FieldPath');
    expect(field.type).toBe('string-array');
  });
});

describe('round C4d byte-array members versus newtype terminals (independent mirror)', () => {
  // The generated `SLICE_NEWTYPES` table must be EXACTLY this closed key set:
  // the two `u64` newtypes plus the seeded `SecretString`. A new newtype key
  // here would mean the generator admitted something beyond the C3 rule.
  it('SLICE_NEWTYPES has the exact closed key set CursorId/RequestExecId/SecretString', () => {
    expect(Object.keys(SLICE_NEWTYPES)).toEqual(['CursorId', 'RequestExecId', 'SecretString']);
  });

  it('SchemaMigrationPredecessor.checksum is the byte-array tag, len 32, from [u8; 32]', () => {
    const snapshotField = snapshot.types['SchemaMigrationPredecessor']!.fields!.find(
      (field) => field.wire === 'checksum',
    )!;
    expect(snapshotField.type).toBe('[u8; 32]');
    const row = SLICE_STRUCTS['SchemaMigrationPredecessor']!.fields.find(
      (field) => field.wire === 'checksum',
    ) as unknown as MemberRow & { type: string; len?: number };
    // The EXACT generated-table row: byte arrays are a MEMBER grammar only
    // (the `byte-array` tag with the fixed `len`); the generator's `terminalTag`
    // has no byte-array tag, so a newtype over `[u8; N]` can never join.
    expect(JSON.stringify(row)).toBe(
      JSON.stringify({ index: 2, wire: 'checksum', type: 'byte-array', len: 32, option: false, serde: [] }),
    );
    expect((SLICE_NEWTYPES as Readonly<Record<string, unknown>>)['SchemaMigrationPredecessor']).toBeUndefined();
  });

  it('a transparent newtype over [u8; 16] stays out of the regenerated tables', () => {
    // Mutated-snapshot control: a snapshot copy gains a transparent newtype
    // over `[u8; 16]`; the C3 newtype terminal rule has no byte-array tag, so
    // the type must NOT join `SLICE_NEWTYPES` (or any other generated table).
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    mutated.types['ByteFingerprint'] = {
      kind: 'newtype',
      verdict: 'indexed',
      impl: 'derived',
      serde: [{ name: 'transparent' }],
      fields: [{ wire: '0', type: '[u8; 16]' }],
    };
    const generated = generateNestedTables(mutated);
    expect(generated.includes("'ByteFingerprint'")).toBe(false);
    expect(generated.includes("'ByteFingerprint': Object.freeze({")).toBe(false);
    // The mutated snapshot is otherwise identical to the parsed snapshot, so
    // with no table row emitted the regenerated text stays byte-for-byte
    // identical to the committed `nested.gen.ts`.
    expect(generated).toBe(committedNested);
  });
});

describe('round C4gh slice additions: mutated-snapshot drift controls', () => {
  it('a mutated externally tagged enum variant list drifts the tables (moved from ids-drift.test.ts)', () => {
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    mutated.types['VisibilityWait'] = {
      ...mutated.types['VisibilityWait']!,
      variants: mutated.types['VisibilityWait']!.variants!.slice(1),
    };
    expect(generateNestedTables(mutated)).not.toBe(committedNested);
  });

  it('mutating the At newtype inner type evicts At and drifts the tables', () => {
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const entry = mutated.types['At']!;
    // An unannotated `Vec<u8>` is NOT an admissible member (it needs
    // `with: serde_bytes`), so the newtype variant fails closed and the
    // whole enum is evicted from the tables.
    const variants = entry.variants!.map((variant) =>
      variant.wire === 'timestamp'
        ? { ...variant, fields: [{ ...variant.fields![0]!, type: 'Vec<u8>' }] }
        : variant,
    );
    mutated.types['At'] = { ...entry, variants };
    const generated = generateNestedTables(mutated);
    expect(generated).not.toBe(committedNested);
    expect(generated.includes("'At'")).toBe(false);
  });

  it('an unpinned default fn on OrderByItem.direction fails the generation closed', () => {
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const entry = mutated.types['OrderByItem']!;
    const fields = entry.fields!.map((field) =>
      field.wire === 'direction'
        ? { ...field, serde: [{ name: 'default', value: 'default_bogus' }] }
        : field,
    );
    mutated.types['OrderByItem'] = { ...entry, fields };
    expect(() => generateNestedTables(mutated)).toThrowError(/unpinnable default fn/);
  });

  it('adding deserialize_with to a PurgeScope member evicts PurgeScope AND PurgeHistoryOp', () => {
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const entry = mutated.types['PurgeScope']!;
    const variants = entry.variants!.map((variant) => ({
      ...variant,
      fields: [{ ...variant.fields![0]!, serde: [{ name: 'deserialize_with', value: 'de_x' }] }],
    }));
    mutated.types['PurgeScope'] = { ...entry, variants };
    const generated = generateNestedTables(mutated);
    expect(generated.includes("'PurgeScope'")).toBe(false);
    expect(generated.includes("'PurgeHistoryOp'")).toBe(false);
    expect(generated).not.toBe(committedNested);
  });

  it('demoting SubAction to hand_written evicts SubAction AND AlterSubscriptionOp', () => {
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    mutated.types['SubAction'] = { ...mutated.types['SubAction']!, impl: 'hand_written' };
    const generated = generateNestedTables(mutated);
    expect(generated.includes("'SubAction'")).toBe(false);
    expect(generated.includes("'AlterSubscriptionOp'")).toBe(false);
    expect(generated).not.toBe(committedNested);
  });

  it('a non-alias foreign member type still keeps its struct out (ChgrpOp rider check)', () => {
    // Control that the FieldPath admission did not widen anything else:
    // renaming the AlterSubscriptionOp action member to a snapshot-foreign
    // type evicts the struct (fail-closed member rule).
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const entry = mutated.types['AlterSubscriptionOp']!;
    const fields = entry.fields!.map((field) =>
      field.wire === 'action' ? { ...field, type: 'FieldRoute' } : field,
    );
    mutated.types['AlterSubscriptionOp'] = { ...entry, fields };
    const generated = generateNestedTables(mutated);
    expect(generated.includes("'AlterSubscriptionOp'")).toBe(false);
  });

  it('the round C4hi Vec<FieldPath> pair seeds are exactly the closed member-level set', () => {
    // Independent mirror of the round C4hi pair gate: the ONLY snapshot
    // member whose type is exactly `Vec<FieldPath>` is `GroupBy.fields`, so
    // the closed pair set must be exactly that key — and the committed table
    // must carry the vec:true string-array row for it.
    const riders: string[] = [];
    for (const [name, entry] of Object.entries(snapshot.types)) {
      if (entry.kind !== 'struct') continue;
      for (const field of entry.fields ?? []) {
        if (field.type === 'Vec<FieldPath>') riders.push(`${name}.${field.wire}`);
      }
    }
    expect([...VEC_FIELD_PATH_PAIR_SEEDS]).toEqual(['GroupBy.fields']);
    expect(riders).toEqual([...VEC_FIELD_PATH_PAIR_SEEDS]);
    const row = SLICE_STRUCTS['GroupBy']!.fields[0] as unknown as MemberRow & { type: string; vec?: boolean };
    expect(row.type).toBe('string-array');
    expect(row.vec).toBe(true);
    // Regeneration drift control: renaming the `fields` wire while RETAINING
    // the exact `Vec<FieldPath>` member type evicts GroupBy (the pair key
    // `GroupBy.renamed` is unseeded) and changes the generated text — this
    // fails if the member-level pair gate is removed.
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const entry = mutated.types['GroupBy']!;
    const fields = entry.fields!.map((field) =>
      field.wire === 'fields' ? { ...field, wire: 'renamed' } : field,
    );
    mutated.types['GroupBy'] = { ...entry, fields };
    const generated = generateNestedTables(mutated);
    expect(generated.includes("'GroupBy'")).toBe(false);
    expect(generated).not.toBe(committedNested);
  });

  it('the Vec<FieldPath> pair seeds are never enum-variant keys and an unseeded Vec<FieldPath> enum variant member fails closed', () => {
    // The closed pair seed list is EXACTLY the plain-struct
    // `${typeName}.${field.wire}` set: no key is a
    // `<enum>::<variant>.<member>` seed, so an externally tagged enum
    // variant member riding the exact `Vec<FieldPath>` widening has no seed
    // of its own.
    expect([...VEC_FIELD_PATH_PAIR_SEEDS]).toEqual(['GroupBy.fields']);
    expect(VEC_FIELD_PATH_PAIR_SEEDS.every((key) => !key.includes('::'))).toBe(true);
    // Independent premise: no snapshot enum variant member carries the exact
    // `Vec<FieldPath>` type, so the generated output today carries no enum
    // variant row for it and the committed text is unchanged.
    const riders: string[] = [];
    for (const [name, entry] of Object.entries(snapshot.types)) {
      if (entry.kind !== 'enum') continue;
      for (const variant of entry.variants ?? []) {
        for (const field of variant.fields ?? []) {
          if (field.type === 'Vec<FieldPath>') riders.push(`${name}::${variant.wire}.${field.wire}`);
        }
      }
    }
    expect(riders).toEqual([]);
    expect(generateNestedTables(snapshot)).toBe(committedNested);
    // Synthetic mutation (fail-closed regression): `DdlOpState` is a seeded
    // C4gh externally tagged enum whose `failed` variant member
    // `fault: WireFault` is admissible; retyping that member to the exact
    // `Vec<FieldPath>` widening makes it ride `memberTag`'s admitted form,
    // but its owner/member pair key `DdlOpState::failed.fault` is NOT in
    // the closed pair seed list, so `extEnumAdmissible` must fail closed and
    // the enum must NOT be generated (this fails if the enum gate is
    // removed — the member would ride the widening into the tables).
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const entry = mutated.types['DdlOpState']!;
    const variants = entry.variants!.map((variant) =>
      variant.wire === 'failed'
        ? {
            ...variant,
            fields: variant.fields!.map((field) =>
              field.wire === 'fault' ? { ...field, type: 'Vec<FieldPath>' } : field,
            ),
          }
        : variant,
    );
    mutated.types['DdlOpState'] = { ...entry, variants };
    const generated = generateNestedTables(mutated);
    expect(generated.includes("'DdlOpState'")).toBe(false);
    expect(generated).not.toBe(committedNested);
  });

  it('the empty grammar variant-form seeds admit no externally tagged enum gain', () => {
    // Round grammar (task #2114) independent mirror control: the generator's
    // fail-closed enum gate for the two new member forms (the pinned
    // double-option `Option<Option<u64>>` +
    // `deserialize_with = deserialize_double_option`, and the tuple-pair
    // `Vec<(u64, String)>`) is keyed by exact `Enum::variant` seeds that are
    // EMPTY today. This control re-derives the premise independently: no
    // externally tagged enum variant member of the snapshot carries either
    // form, so the empty seed set pins that NO enum variant gains selection
    // through the round — the ext enum tables stay exactly the C4gh seeds.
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

  it('the round C4j2 Vec<Vec<String>> pair seeds are exactly the closed member-level set (round numeric-fkts20: CreateIndexOp retyped to Vec<IdPath>)', () => {
    // Independent mirror of the round C4j2 pair gate (NOT an import of
    // `generate-nested.ts`): the ONLY snapshot member whose type is EXACTLY
    // `Vec<Vec<String>>` is now the unseeded adapter-owned
    // `BatchResponse.execution_plan` — round numeric-fkts20 retyped the two
    // seeded `CreateIndexOp` members to `Vec<IdPath>` (the numeric `IdPath`
    // grammar, `create_index_op_tests.rs` MINIMAL_NUMERIC 30-45 pins
    // `02 91 91 01`), so they ride the closed ONE-member
    // `HAND_WRITTEN_DENY_UNKNOWN_STRUCT_ORACLE_SEEDS` set plus the exact
    // `Vec<IdPath>` member form instead of the pair seeds.
    const riders: string[] = [];
    for (const [name, entry] of Object.entries(snapshot.types)) {
      if (entry.kind !== 'struct') continue;
      for (const field of entry.fields ?? []) {
        if (field.type === 'Vec<Vec<String>>') riders.push(`${name}.${field.wire}`);
      }
    }
    // `BatchResponse.execution_plan` is a list of op-slot lists, not of names.
    expect(riders).toEqual([]);
    // The closed pair set is exactly the two historical keys (never the
    // unseeded BatchResponse).
    expect([...VEC_VEC_STRING_PAIR_SEEDS]).toEqual(['CreateIndexOp.fields', 'CreateIndexOp.include']);
    // `BatchResponse` stays OUT of the struct tables (adapter-owned), but the
    // committed module carries its `SLICE_ADAPTERS` row — the `.freeze({`
    // text therefore IS present (round C4l; `members: 6`).
    expect(Object.hasOwn(SLICE_STRUCTS, 'BatchResponse')).toBe(false);
    expect(committedNested.includes(`'BatchResponse': Object.freeze({`)).toBe(true);
    // The retyped members carry the exact generated rows: the numeric
    // `u64-array` tag with `vec: true` (an array of `IdPath` u64 arrays),
    // `include` additionally with its pinned bare-Vec default `dv: []`.
    const fieldsRow = SLICE_STRUCTS['CreateIndexOp']!.fields[2] as unknown as MemberRow & { vec?: boolean };
    expect(fieldsRow.wire).toBe('fields');
    expect(fieldsRow.type).toBe('u64-array');
    expect(fieldsRow.vec).toBe(true);
    const includeRow = SLICE_STRUCTS['CreateIndexOp']!.fields[14] as unknown as MemberRow & { vec?: boolean; dv?: unknown };
    expect(includeRow.wire).toBe('include');
    expect(includeRow.type).toBe('u64-array');
    expect(includeRow.vec).toBe(true);
    expect(includeRow.dv).toEqual([]);
    // Regeneration drift control: dropping the `deny_unknown_fields` fact
    // evicts CreateIndexOp (the closed
    // `HAND_WRITTEN_DENY_UNKNOWN_STRUCT_ORACLE_SEEDS` admission demands the
    // exact fact) and changes the generated text — this fails if the
    // hand_written deny_unknown_fields gate is removed.
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const entry = mutated.types['CreateIndexOp']!;
    mutated.types['CreateIndexOp'] = {
      ...entry,
      serde: (entry.serde ?? []).filter((fact) => fact.name !== 'deny_unknown_fields'),
    };
    const generated = generateNestedTables(mutated);
    expect(generated.includes("'CreateIndexOp'")).toBe(false);
    expect(generated).not.toBe(committedNested);
  });
});

// ── round C4gh follow-up: plain-Serde class mirror over the typed reader ────

/**
 * Reads the bytes as one `type` slice value and returns the WireStrictError
 * kind, failing the frame when it decodes. Depth mirrors the slice budget
 * hand-off (`readSliceValue(reader, type, depth)`).
 */
function expectRejected(bytes: readonly number[], type: string, kind: WireStrictErrorKind): void {
  try {
    readSliceValue(new StrictReader(new Uint8Array([...bytes])), type, 16);
  } catch (error) {
    if (error instanceof WireStrictError) {
      expect(error.kind, `${type} over [${bytes.map((b) => b.toString(16)).join(' ')}]`).toBe(kind);
      return;
    }
    throw error;
  }
  throw new Error(`${type} frame [${bytes.join(' ')}] unexpectedly decoded`);
}

describe('round C4gh plain-Serde classes mirror the exact converted oracles', () => {
  // `purge_tests.rs:236-247` — wire_decode::<PurgeScope>.
  it('PurgeScope: unknown id, empty map, bare payload id, extra entry are decode', () => {
    expectRejected([0x81, 0x02, 0xc0], 'PurgeScope', 'decode'); // unknown unsigned id 2; 3 bytes: 0x81 map(1 entry), 0x02 key, 0xc0 nil — 1+1+1
    expectRejected([0x80], 'PurgeScope', 'decode'); // empty enum map; 1 byte: 0x80 map(0 entries)
    expectRejected([0x01], 'PurgeScope', 'decode'); // bare payload-variant id 1; 1 byte: 0x01 positive int
    expectRejected([0x82, 0x00, 0xc0, 0x01, 0xc0], 'PurgeScope', 'decode'); // second entry; 5 bytes: 0x82 map(2), key 0x00 + nil 0xc0, key 0x01 + nil 0xc0 — 1+2+2
  });

  // `purge_tests.rs:245-252` — payload-level classes the reader already pins.
  it('PurgeScope: wrong member type is decode, positional payload stays positional-struct', () => {
    expectRejected([0x81, 0x00, 0x81, 0x00, 0xa1, 0x78], 'PurgeScope', 'decode'); // str where u64; 6 bytes: 0x81 outer map(1), key 0x00, inner 0x81 map(1), key 0x00, fixstr(1) 0xa1 marker + 0x78 'x' — 1+1+1+1+2
    expectRejected([0x81, 0x00, 0x91, 0x00], 'PurgeScope', 'positional-struct'); // [0] payload; 4 bytes: 0x81 map(1), key 0x00, value 0x91 array(1) + 0x00 — 1+1+1+1
  });

  // `purge_tests.rs:238-239` — identifier boundary classes are unchanged.
  it('PurgeScope: string and signed identifiers stay invalid-identifier', () => {
    expectRejected([0x81, 0xa1, 0x78, 0xc0], 'PurgeScope', 'invalid-identifier'); // string id; 4 bytes: 0x81 map(1), key 0xa1 fixstr(1) + 0x78 'x', value 0xc0 nil — 1+2+1
    expectRejected([0x81, 0xd0, 0x00, 0xc0], 'PurgeScope', 'invalid-identifier'); // signed id; 4 bytes: 0x81 map(1), key 0xd0 int8 + 0x00, value 0xc0 nil — 1+2+1
  });

  // `subscription_tests.rs:271-290` — wire_decode::<SubAction>.
  it('SubAction: unknown id, empty map, bare payload id, extra entry are decode', () => {
    expectRejected([0x81, 0x03, 0xc0], 'SubAction', 'decode'); // unknown unsigned id 3; 3 bytes: 0x81 map(1), key 0x03, value 0xc0 — 1+1+1
    expectRejected([0x80], 'SubAction', 'decode'); // empty enum map; 1 byte: 0x80 map(0)
    expectRejected([0x02], 'SubAction', 'decode'); // bare SetProfile id, no payload; 1 byte: 0x02
    expectRejected([0x82, 0x00, 0xc0, 0x01, 0xc0], 'SubAction', 'decode'); // second entry; 5 bytes: 0x82 map(2) + (key,nil) x2 — 1+2+2
    expectRejected([0x81, 0xa1, 0x78, 0xc0], 'SubAction', 'invalid-identifier'); // string id; 4 bytes: 0x81 map(1) + fixstr key(2) + nil — 1+2+1
    expectRejected([0x81, 0xd0, 0x00, 0xc0], 'SubAction', 'invalid-identifier'); // signed id; 4 bytes: 0x81 map(1) + int8 key(2) + nil — 1+2+1
    expectRejected([0xc4, 0x00], 'SubAction', 'invalid-identifier'); // bare bin tag; 2 bytes: bin8 marker + len 0 — 1+1 (strict_ids.rs:78-88 rejects bytes, entry.rs:67-77 maps it)
    expectRejected([0x82, 0xa1, 0x78, 0xc0, 0x01, 0xc0], 'SubAction', 'decode'); // map(2) with a STRING first key: the length is rejected before the key is read; 6 bytes: 1+2+1+1+1
    expectRejected([0x81, 0x00, 0x05], 'SubAction', 'decode'); // unit variant `pause` with a non-nil payload; 3 bytes: 0x81 map(1), key 0x00, int 5 — 1+1+1 (rmp-serde unit_variant expects nil)
  });

  // `ddl_op_state_tests.rs:181-200` — wire_decode::<DdlOpState>.
  it('DdlOpState: unknown id, empty map, bare payload id, extra entry, scalar/array payloads', () => {
    expectRejected([0x81, 0x05, 0xc0], 'DdlOpState', 'decode'); // unknown unsigned id 5; 3 bytes: 0x81 map(1), key 0x05, value 0xc0 — 1+1+1
    expectRejected([0x80], 'DdlOpState', 'decode'); // empty enum map; 1 byte: 0x80 map(0)
    expectRejected([0x01], 'DdlOpState', 'decode'); // bare Succeeded id, no payload; 1 byte: 0x01
    expectRejected([0x82, 0x00, 0xc0, 0x01, 0xc0], 'DdlOpState', 'decode'); // second entry; 5 bytes: 0x82 map(2) + (key,nil) x2 — 1+2+2
    expectRejected([0x81, 0x01, 0x81, 0x00, 0xa1, 0x78], 'DdlOpState', 'decode'); // str where u64; 6 bytes: 0x81 outer map(1), key 0x01, inner 0x81 map(1), key 0x00, fixstr(1) 0xa1 marker + 0x78 'x' — 1+1+1+1+2
    expectRejected([0x81, 0x01, 0x00], 'DdlOpState', 'decode'); // SCALAR_FOR_STRUCT; 3 bytes: 0x81 map(1), key 0x01, value 0x00 int — 1+1+1
    expectRejected([0x81, 0xa1, 0x78, 0xc0], 'DdlOpState', 'invalid-identifier'); // string id; 4 bytes: 0x81 map(1) + fixstr key(2) + nil — 1+2+1
    expectRejected([0x81, 0xd0, 0x00, 0xc0], 'DdlOpState', 'invalid-identifier'); // signed id; 4 bytes: 0x81 map(1) + int8 key(2) + nil — 1+2+1
  });

  // `ddl_op_state_tests.rs:196-197` (TRAILING_BYTES): a valid bare unit id
  // plus junk — the value decodes, the strict `finish` raises the class.
  it('DdlOpState: trailing bytes after a valid bare unit id are decode at finish', () => {
    const reader = new StrictReader(new Uint8Array([0x00, 0xff])); // 2 bytes: 0x00 bare unit id (decodes), 0xff trailing junk caught by finish — 1+1
    expect(readSliceValue(reader, 'DdlOpState', 16)).toBe('in_progress');
    try {
      reader.finish();
    } catch (error) {
      if (error instanceof WireStrictError) {
        expect(error.kind).toBe('decode');
        expect(error.name).toBe('WireStrictError');
        return;
      }
      throw error;
    }
    throw new Error('trailing bytes accepted after the unit variant');
  });

  // `ddl_op_kind_tests.rs:236-249` — wire_decode::<DdlOpKind> (no unit variants).
  it('DdlOpKind: empty map, bare payload id, extra entry, wrong member type are decode', () => {
    expectRejected([0x81, 0x0b, 0xc0], 'DdlOpKind', 'decode'); // unknown unsigned id 11; 3 bytes: 0x81 map(1), key 0x0b, value 0xc0 — 1+1+1
    expectRejected([0x80], 'DdlOpKind', 'decode'); // empty enum map; 1 byte: 0x80 map(0)
    expectRejected([0x00], 'DdlOpKind', 'decode'); // bare CreateHashIndex id, no payload; 1 byte: 0x00
    expectRejected([0x82, 0x00, 0xc0, 0x01, 0xc0], 'DdlOpKind', 'decode'); // second entry; 5 bytes: 0x82 map(2) + (key,nil) x2 — 1+2+2
    expectRejected([0x81, 0x00, 0x81, 0x00, 0xc0], 'DdlOpKind', 'decode'); // nil where str; 5 bytes: 0x81 outer map(1), key 0x00, inner 0x81 map(1), key 0x00, 0xc0 nil — 1+1+1+1+1
    expectRejected([0x81, 0xa1, 0x78, 0xc0], 'DdlOpKind', 'invalid-identifier'); // string id; 4 bytes: 0x81 map(1) + fixstr key(2) + nil — 1+2+1
    expectRejected([0x81, 0xd0, 0x00, 0xc0], 'DdlOpKind', 'invalid-identifier'); // signed id; 4 bytes: 0x81 map(1) + int8 key(2) + nil — 1+2+1
  });

  // `at_tests.rs:143-151` — wire_decode::<At> (newtype payload members).
  it('At: unknown id and wrong newtype payload member are decode', () => {
    expectRejected([0x81, 0x02, 0xc0], 'At', 'decode'); // unknown unsigned id 2; 3 bytes: 0x81 map(1), key 0x02, value 0xc0 — 1+1+1
    expectRejected([0x81, 0x00, 0xa1, 0x78], 'At', 'decode'); // str where u64; 4 bytes: 0x81 map(1), key 0x00, value 0xa1 fixstr(1) + 0x78 'x' — 1+1+1+1
    expectRejected([0x81, 0xa1, 0x78, 0xc0], 'At', 'invalid-identifier'); // string id; 4 bytes: 0x81 map(1) + fixstr key(2) + nil — 1+2+1
    expectRejected([0x81, 0xd0, 0x00, 0xc0], 'At', 'invalid-identifier'); // signed id; 4 bytes: 0x81 map(1) + int8 key(2) + nil — 1+2+1
  });

  // Default behavior for a CUSTOM (non-plain) external enum is unchanged:
  // the same shapes keep their original classes (AggregateField, whose
  // payload variant 0 / unit variant 1 mirror the plain probes).
  it('AggregateField keeps invalid-shape / multiple-entries / invalid-identifier defaults', () => {
    expectRejected([0x80], 'AggregateField', 'invalid-shape'); // empty map; 1 byte: 0x80 map(0)
    // Oracle `aggregate_field_tests.rs:49-50`: the hand-written visitor refuses a bare payload id as an identifier.
    expectRejected([0x00], 'AggregateField', 'invalid-identifier'); // bare payload id; 1 byte: 0x00
    // Oracle `aggregate_field_tests.rs:55-58`: the map(2) frame with a VALID
    // first payload (IdPath [2]) still hits the length check -> multiple
    // entries. Byte recount: 6 bytes = 0x82 map hdr + (0x00 key + 0x91 arr
    // hdr + 0x02 id) + 0x01 key + 0xc0 = 1+3+1+1.
    expectRejected([0x82, 0x00, 0x91, 0x02, 0x01, 0xc0], 'AggregateField', 'multiple-entries'); // 6 bytes: 1+3+1+1
    // Nil FIRST payload fails before the length check, so the class is
    // `decode`, not `multiple-entries`. Byte recount: 5 bytes = 0x82 map hdr
    // + (0x00 key + 0xc0 nil) + (0x01 key + 0xc0 nil) = 1+2+2.
    expectRejected([0x82, 0x00, 0xc0, 0x01, 0xc0], 'AggregateField', 'decode'); // 5 bytes: 1+2+2
    expectRejected([0x81, 0x05, 0xc0], 'AggregateField', 'invalid-identifier'); // unknown id; 3 bytes: 0x81 map(1), key 0x05, value 0xc0 — 1+1+1
    // The bare unit id still decodes its wire name (`{id: nil}` also does).
    expect(readSliceValue(new StrictReader(new Uint8Array([0x01])), 'AggregateField', 16)).toBe('All'); // 1 byte: 0x01 bare unit id — 1
    expect(readSliceValue(new StrictReader(new Uint8Array([0x81, 0x01, 0xc0])), 'AggregateField', 16)).toBe('All'); // 3 bytes: 0x81 map(1), key 0x01, value 0xc0 — 1+1+1
  });

  // Plain-Serde enum-site classes through the owning struct oracle
  // (`subscription_tests.rs`): nil AT the `SubAction` enum site inside
  // AlterSubscriptionOp is `decode` (line 309 "action nil"), while a bare
  // string enum tag there is `invalid-identifier` (lines 323-328). The
  // unsigned unknown / unknown signed / bare payload / unit-non-nil enum
  // classes stay as pinned above — the reader classifies them, not these
  // struct-level controls.
  it('AlterSubscriptionOp: nil and string tags at the SubAction site mirror the oracle', () => {
    expectRejected([0x82, 0x00, 0xa1, 0x73, 0x01, 0xc0], 'AlterSubscriptionOp', 'decode'); // 6 bytes: 0x82 map hdr + (0x00 key + 0xa1 73 fixstr(1)) + (0x01 key + 0xc0 nil) = 1+3+1+1
    expectRejected([0x82, 0x00, 0xa1, 0x73, 0x01, 0xa1, 0x78], 'AlterSubscriptionOp', 'invalid-identifier'); // 7 bytes: 0x82 map hdr + (0x00 key + 0xa1 73 fixstr(1)) + (0x01 key + 0xa1 78 fixstr(1)) = 1+3+1+2
    expectRejected([0x90], 'SubAction', 'decode'); // 1 byte: fixarray(0); plain wrong shape → decode (strict_ids.rs:41-88, entry.rs:67-95)
    expectRejected([0xc3], 'SubAction', 'decode'); // 1 byte: true; plain wrong shape → decode
    expectRejected([0x81, 0xc3, 0xc0], 'SubAction', 'decode'); // bool key; 3 bytes: map(1)+bool key 0xc3+nil = 1+1+1; Unsigned visitor has no bool override → Decode
    expectRejected([0x81, 0x90, 0xc0], 'SubAction', 'decode'); // array key; 3 bytes: map(1)+fixarray(1) key 0x90+nil = 1+1+1; Unsigned has no visit_seq → Decode (entry.rs:53-54)
    expectRejected([0x81, 0x80, 0xc0], 'SubAction', 'decode'); // map key; 3 bytes: map(1)+fixmap(1) key 0x80+nil = 1+1+1; Unsigned has no visit_map → Decode (entry.rs:53-54)
  });
});

// ── Round 373 (`InsertOp.on_conflict` wire closure) ─────────────────────────
// Independent controls over the round additions: every expectation below is
// re-derived from THIS file's own snapshot load and compared against the
// committed tables; the only seed-literal cross-check is the closed round
// inventory itself (`C4L_SNAPSHOT_ADDITIONS` in `../../c4k-seeds.ts` versus
// the independent mirror in `../__tests__/adapter-mirror.ts`), so the seed
// cannot silently drift from the mirror or the snapshot. No selection gate
// widens: `ConflictAction` is an all-unit plain derived enum and
// `InsertConflict` a derived plain struct over the `string-array` terminal
// and that enum — the generator's plain rules select both, and the numeric
// bytes are the REAL-encoder goldens of
// `converted/roots_side/insert_conflict_tests.rs`.
describe('round 373: the InsertOp.on_conflict additions', () => {
  it('the closed seed inventory equals the independent mirror and is exactly the two snapshot additions', async () => {
    const { C4L_SNAPSHOT_ADDITIONS } = await import('../../c4k-seeds.js');
    const { C4L_SNAPSHOT_ADDITIONS_MIRROR } = await import('./adapter-mirror.js');
    expect([...C4L_SNAPSHOT_ADDITIONS].sort()).toEqual(['ConflictAction', 'InsertConflict']);
    expect([...C4L_SNAPSHOT_ADDITIONS_MIRROR].sort()).toEqual([...C4L_SNAPSHOT_ADDITIONS].sort());
    // Both names exist in the snapshot with the round's kinds and are slice-selected.
    for (const name of C4L_SNAPSHOT_ADDITIONS) {
      expect(snapshot.types[name], name).toBeDefined();
    }
    expect(snapshot.types['InsertConflict']!.kind).toBe('struct');
    expect(snapshot.types['ConflictAction']!.kind).toBe('enum');
    expect(SLICE_STRUCTS['InsertConflict']).toBeDefined();
    expect(SLICE_ENUMS['ConflictAction']).toBeDefined();
  });

  it('the generated InsertConflict rows are exactly the snapshot rows, and ConflictAction is the bare-id enum', () => {
    const conflict = snapshot.types['InsertConflict']!;
    const deny = (conflict.serde ?? []).some((fact) => fact.name === 'deny_unknown_fields');
    expect(SLICE_STRUCTS['InsertConflict']).toEqual({
      deny,
      fields: (conflict.fields ?? []).map((field, index) => ({
        index,
        wire: field.wire,
        // The generated table spells the `Vec<IdPath>` member as the
        // `u64-array` vector tag (see `../generate-nested.ts` `memberTag`),
        // so mirror that exact row shape before comparing.
        type: field.type === 'Vec<IdPath>' ? 'u64-array' : field.type,
        ...(field.type === 'Vec<IdPath>' ? { vec: true } : {}),
        option: field.type.startsWith('Option<'),
        serde: (field.serde ?? []).map((fact) =>
          fact.value === undefined ? [fact.name] : [fact.name, fact.value],
        ),
      })),
    });
    const action = snapshot.types['ConflictAction']!;
    expect(SLICE_ENUMS['ConflictAction']).toEqual((action.variants ?? []).map((variant) => variant.wire));
    expect(SLICE_ENUMS['ConflictAction']).toEqual(['select']);
    // The append-only key-4 member of the already-slice `InsertOp` is exactly
    // the seeded struct, with its pinned default/skip facts.
    const onConflict = snapshot.types['InsertOp']!.fields!.find((field) => field.wire === 'on_conflict')!;
    expect(onConflict).toMatchObject({ numeric_id: 4 });
    expect(onConflict.type).toBe('Option<InsertConflict>');
    // InsertOp is not generated yet (owner admission into the generator is
    // pending): read the member from the wire-dictionary.json snapshot.
    const insertOpRow = {
      index: 4,
      wire: onConflict.wire,
      type: onConflict.type === 'Option<InsertConflict>' ? 'InsertConflict' : onConflict.type,
      option: onConflict.type.startsWith('Option<'),
      dv: null,
      serde: (onConflict.serde ?? []).map((fact) =>
        fact.value === undefined ? [fact.name] : [fact.name, fact.value],
      ),
    };
    expect(insertOpRow).toEqual({
      index: 4,
      wire: 'on_conflict',
      type: 'InsertConflict',
      option: true,
      dv: null,
      serde: [['default'], ['skip_serializing_if', 'Option::is_none']],
    });
  });
});
