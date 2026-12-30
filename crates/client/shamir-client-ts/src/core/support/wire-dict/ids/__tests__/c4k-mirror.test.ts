/**
 * Round C4k (task #2030, prompt 277) mirror drift fixture, split OUT of
 * `ids-drift.test.ts` to keep that file within its 1000-line budget. The
 * mirrors here are independent of `../../c4k-seeds.ts` — a mirror that
 * disagrees with the seed file is how a previous round broke CI.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { C4K_BLOCKED_TYPES } from '../../c4k-seeds.js';
import { generateNestedTables } from '../generate-nested.js';

import { SLICE_ADAPTERS, SLICE_EXT_ENUMS } from '../generated/nested.gen.js';
import { DB_REQUEST_PAYLOAD_FIELDS, DB_RESPONSE_PAYLOAD_FIELDS } from '../generated/ids.gen.js';
import {
  ADAPTER_MODULE_NAMES,
  ADAPTER_ORACLE_SEEDS,
  SLICE,
  snapshot,
  type Snapshot,
} from './adapter-mirror.js';

const committedNestedUrl = new URL('../generated/nested.gen.ts', import.meta.url);
const committedNested = readFileSync(committedNestedUrl, 'utf8');

/** The C4k adapter seed (mirror of `C4K_ADAPTER_ORACLE_SEEDS` in
 * `../../c4k-seeds.ts`): exact numeric goldens `SIMPLE_NUMERIC`/
 * `KEYSET_MIN_NUMERIC`/`MINIMAL_NUMERIC`/`FULL_NUMERIC`
 * (`converted/ddl_side/field_rule_tests.rs` lines 94-199, asserted 290-446
 * against the REAL `wire_encode`; `MINIMAL_NUMERIC` lines 117-121 is
 * decoder coverage only). The `record` ROOT is ADMITTED by the C4k
 * remainder: `cursor_roots_tests.rs` pins its exact numeric bytes
 * (`RECORD_NUMERIC` = `81 1b 81 00 07`). `QueryRecord` is adapter-owned too (exact
 * literals `converted/read_side/core/query_record_tests.rs`). */
const C4K_ADAPTER_SEEDS: Readonly<Record<string, { adapter: string; members: number }>> = {
  FieldRuleDto: { adapter: 'field-rule-dto', members: 4 },
  QueryRecord: { adapter: 'query-record', members: 0 },
};

/** The C4k ADMITTED structs (the former `C4K_BLOCKED_TYPES` entry plus the
 * remainder, mirror of `../../c4k-seeds.ts`): `Select` closes over the C4j2
 * addition `SelectItem` and its exact bytes are the `Select::all()` sub-frame
 * of the ReadQuery golden (`read_query_tests.rs` NUMERIC bytes 10-15
 * `82 00 91 00 01 c2`, asserted 58 against the REAL encoder). The owner
 * budget decision moved the derived `SLICE_DEPTH_BUDGET` 4 -> 5. The C4k
 * remainder admits `ReadQuery`/`QueryResult`/`AddSchemaRuleOp`/
 * `CreateTableOp`/`SetTableSchemaOp` (oracle f1ec38025 pins each full
 * reached shape) and the derived budget moves 5 -> 6: the graph-derived
 * longest path is now ReadQuery -> Select -> SelectItem -> SelectExpr ->
 * SelectExprValue (5 slice-graph levels + 1 root-payload level). */
const C4K_ADMITTED_STRUCTS: ReadonlySet<string> = new Set([
  'Select', 'ReadQuery', 'QueryResult', 'AddSchemaRuleOp', 'CreateTableOp', 'SetTableSchemaOp',
]);

/** The C4k remainder ADMITTED ext enum: `Temporal` (the `Temporal::is_latest`
 * skip predicate's type; pinned by the ReadQuery goldens). */
const C4K_ADMITTED_EXT_ENUMS: ReadonlySet<string> = new Set(['Temporal']);

/** The C4k remainder ADMITTED root payload variants (mirror of
 * `ROOT_ADAPTER_PAYLOAD_SEEDS` in `../../ids/nested-seeds.ts` plus the two
 * unseeded slice-STRUCT closures). */
const C4K_ADMITTED_ROOTS: ReadonlySet<string> = new Set(['create_cursor', 'cursor_page', 'record']);

describe('round C4k mirror drift', () => {
  it('each C4k adapter seed is present, hand_written and adapter-owned', () => {
    for (const [name, expected] of Object.entries(C4K_ADAPTER_SEEDS)) {
      const entry = snapshot.types[name]!;
      expect(entry.impl, name).toBe('hand_written'); // the adapter-owned seed (`named` verdict)
      // The adapter seeds are hand_written: they are generated in the
      // separate `SLICE_ADAPTERS` table, NOT selected by the derived-type
      // fixed-point `SLICE` (which only selects derived enums/newtypes/structs).
      expect(SLICE.has(name), name).toBe(false);
      expect((SLICE_ADAPTERS as Readonly<Record<string, unknown>>)[name], name).toEqual(expected);
      expect(Object.keys(SLICE_ADAPTERS), name).toContain(name);
      expect(ADAPTER_ORACLE_SEEDS.has(name), name).toBe(true);
      expect(ADAPTER_MODULE_NAMES[name], name).toBe(expected.adapter); // the `impl/c4k/` module
      expect(committedNested.includes(`'${name}'`), name).toBe(true); // in the committed tables
    }
    expect(snapshot.types['QueryRecord']).toBeDefined();
    // QueryRecord is adapter-owned (derived-type SLICE never selects it):
    expect(SLICE.has('QueryRecord'), 'QueryRecord').toBe(false);
    expect(Object.hasOwn(SLICE_ADAPTERS, 'QueryRecord'), 'QueryRecord').toBe(true);
    expect((SLICE_ADAPTERS as Readonly<Record<string, unknown>>)['QueryRecord']).toEqual({
      adapter: 'query-record',
      members: 0,
    });
    expect(committedNested.includes("'QueryRecord'"), 'QueryRecord adapter row').toBe(true);
  });

  it('the C4k structs and Temporal are IN the slice and the committed tables', () => {
    for (const name of C4K_ADMITTED_STRUCTS) {
      expect(SLICE.has(name), name).toBe(true);
      expect(ADAPTER_ORACLE_SEEDS.has(name), name).toBe(false); // a struct seed, not an adapter seed
      expect(committedNested.includes(`'${name}'`), name).toBe(true);
    }
    // Select's exact member rows (the first executor's pins, unchanged).
    expect(committedNested.includes("wire: 'items', type: 'SelectItem'"), 'Select items row').toBe(true);
    expect(committedNested.includes("wire: 'distinct', type: 'bool', option: false, dv: false"), 'Select distinct row').toBe(true);
    // ReadQuery's pinned skip predicates and defaults.
    expect(committedNested.includes("wire: 'pagination', type: 'Pagination', option: false, dv: 'None'"), 'ReadQuery pagination row').toBe(true);
    expect(committedNested.includes("skip_serializing_if', 'Temporal::is_latest'"), 'ReadQuery temporal skip').toBe(true);
    expect(committedNested.includes("dv: { items: ['all'], distinct: false }"), 'default_select literal').toBe(true);
    // QueryResult's pinned facts.
    expect(committedNested.includes("skip_serializing_if', 'std::ops::Not::not'"), 'QueryResult skipped skip').toBe(true);
    expect(committedNested.includes("type: 'u64', option: true, vec: true, dv: null"), 'QueryResult versions row').toBe(true);
    expect(committedNested.includes("['with', 'crate::wire::record_id_string::option']"), 'QueryResult op_id base58').toBe(true);
    for (const name of C4K_ADMITTED_EXT_ENUMS) {
      expect(SLICE.has(name), name).toBe(true);
      expect(committedNested.includes(`'${name}': Object.freeze({\n    deny: true,`), `${name} ext table`).toBe(true);
    }
    expect(C4K_BLOCKED_TYPES.size, 'no blocked type remains').toBe(0);
  });

  it('the three cursor roots are IN the committed payload tables (f1ec38025 pins every exact literal)', () => {
    const committedIds = readFileSync(new URL('../generated/ids.gen.ts', import.meta.url), 'utf8');
    type PayloadRow = { readonly type: string };
    const requestFields = DB_REQUEST_PAYLOAD_FIELDS as unknown as Readonly<Record<string, readonly PayloadRow[]>>;
    const responseFields = DB_RESPONSE_PAYLOAD_FIELDS as unknown as Readonly<Record<string, readonly PayloadRow[]>>;
    for (const wire of C4K_ADMITTED_ROOTS) {
      const table = requestFields[wire] ?? responseFields[wire];
      expect(table, wire).toBeDefined();
      expect(committedIds.includes(`'${wire}': Object.freeze([`), wire).toBe(true);
    }
    // create_cursor closes over ReadQuery and the scope fence; cursor_page over QueryResult/CursorId.
    expect(requestFields['create_cursor']!.map((field) => field.type)).toEqual(['u32', 'string', 'ReadQuery', 'u32', 'ScopeTable']);
    expect(responseFields['cursor_page']!.map((field) => field.type)).toEqual(['CursorId', 'QueryResult', 'bool']);
    expect(responseFields['record']!.map((field) => field.type)).toEqual(['QueryRecord']);
  });
});

/** One row of a generated payload/struct field table. */
interface PayloadFieldRow {
  readonly index: number;
  readonly wire: string;
  readonly type: string;
  readonly len?: number;
  readonly option: boolean; readonly double?: true; // round grammar: double-option member flag
  readonly vec?: true;
  readonly dv?: unknown;
  readonly serde: readonly (readonly [string] | readonly [string, string])[];
}

/** The CLOSED seed of externally tagged enums whose numeric bytes a converted
 * oracle pins (round C4a) — the INDEPENDENT mirror copy (must mirror
 * `EXT_ENUM_ORACLE_SEEDS` in `../generate-nested.ts`; a mirror that
 * disagrees with the generator seed is how a previous round broke CI). */
const EXT_ENUM_ORACLE_SEEDS: ReadonlySet<string> = new Set([
  'Actor', 'VisibilityWait', // Actor: Replication Pull — the shared Rust event oracle pins its numeric enum IDs.
  'VisibilityState',
  // `list_op_tests.rs` 44-112 pins every `ListOp` variant; `group_ref_tests.rs`
  // 14-87 pins both `GroupRef` variants (`untagged` describes the NAMED form only).
  'ListOp', 'GroupRef',
  // Round C4c-1 (mirrors `EXT_ENUM_ORACLE_SEEDS` in `../generate-nested.ts`): exact goldens:
  // `ActivityRow` (`admin_side/activity_row_tests.rs` 103-110, 146-149, errors 210-260),
  // `ResourceRef` (`batch_side/resource_ref_tests.rs` 45-99, errors 103-150) and
  // `SelectExprValue`/`AggregateField`/`NumDto` (`read_side/untagged/*_tests.rs`).
  'ActivityRow',
  'ResourceRef',
  'SelectExprValue',
  'AggregateField',
  'NumDto',
  'At',
  'DdlOpKind',
  'DdlOpState',
  'PurgeScope',
  'SubAction',
  'ReplRequest', 'SelectExpr', // round C4d mirror: admin_side/repl_request_tests.rs 50-278; round C4f item 3 mirror: read_side/tagged/select_expr_tests.rs 55-269 pins every accept/reject frame
  'Pagination', 'SelectItem', // round C4j2 mirror: pagination_tests.rs 65-380 and select_item_tests.rs 109-617 pin every accept/reject frame
  'Temporal', // round C4k remainder mirror: the ReadQuery goldens (read_query_tests.rs 21-432) pin the Temporal frames (FULL_NUMERIC `07 81 01 81 00 81 00 09` = AsOf{at: Version(9)}); closes over the already-slice At/OrderDirection enums
  'ReplResponse', // round C4l mirror: the ReplResponse goldens (repl_response_tests.rs — Hello with nonempty publications, Pull and Error) pin the frames; admitted through the dedicated verdict bypass in `sliceSelection`
  'MetricValue', // #2831: the vector `dbresponse-server-metrics` pins both newtype variants.
]);

describe('externally tagged enum tables drift (round C4a)', () => {
  it('SLICE_EXT_ENUMS holds exactly the externally tagged (oracle-seeded) enums of the slice selection', () => {
    // The externals are audited ONLY here, against the CLOSED seed set: a
    // slice enum is external iff it is oracle-seeded (the mixed-shape enums);
    // the full key-order list lives in `ids-c4gh-mirror.test.ts`.
    const expected: string[] = [];
    for (const name of Object.keys(snapshot.types)) {
      const entry = snapshot.types[name]!;
      if (!SLICE.has(name) || entry.kind !== 'enum') continue;
      if (!EXT_ENUM_ORACLE_SEEDS.has(name)) continue;
      expected.push(name);
    }
    expect(Object.keys(SLICE_EXT_ENUMS)).toEqual(expected);
    // The exact snapshot-key-order list is pinned in `ids-c4gh-mirror.test.ts`.
  });

  it('a mutated NAMED-form enum-level fact alone does not evict an oracle seed', () => {
    // Control: adding enum-level `tag`/`content`/`untagged` metadata (the
    // NAMED form) does NOT change the selection or the generated tables —
    // only `flatten` would. The seed stays closed; adding such a fact to a
    // NON-seeded enum admits nothing either.
    for (const fact of [
      { name: 'tag', value: 'type' },
      { name: 'content', value: 'value' },
      { name: 'untagged' },
    ]) {
      const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
      mutated.types['VisibilityWait'] = {
        ...mutated.types['VisibilityWait']!,
        serde: [...(mutated.types['VisibilityWait']!.serde ?? []), fact],
      };
      expect(generateNestedTables(mutated)).toBe(committedNested);
    }
  });

  it('every externally tagged enum table row has the deny flag, index 0..n-1 and the snapshot variant tables', () => {
    for (const [name, table] of Object.entries(SLICE_EXT_ENUMS)) {
      const entry = snapshot.types[name]!;
      const variants = entry.variants!;
      const deny = (entry.serde ?? []).some((fact) => fact.name === 'deny_unknown_fields');
      expect(table.deny, `${name}.deny`).toBe(deny);
      expect(table.variants.length, name).toBe(variants.length);
      table.variants.forEach((variant, index) => {
        expect(variant.index, `${name}[${index}].index`).toBe(index);
        expect(variant.wire, `${name}[${index}].wire`).toBe(variants[index]!.wire);
        expect(variant.unit, `${name}[${index}].unit`).toBe(variants[index]!.shape === 'unit');
        const fields = variant.unit ? [] : variants[index]!.fields ?? [];
        expect(variant.fields.length, `${name}[${index}].fields`).toBe(fields.length);
        variant.fields.forEach((row, fieldIndex) => {
          const field = fields[fieldIndex]!;
          const payloadRow = row as unknown as PayloadFieldRow;
          expect(payloadRow.index, `${name}[${fieldIndex}]`).toBe(fieldIndex);
          expect(payloadRow.wire).toBe(field.wire);
          expect(/^Option<.+>$/.test(field.type)).toBe(payloadRow.option);
          const expectedSerde = (field.serde ?? []).map((fact) =>
            fact.value === undefined ? [fact.name] : [fact.name, fact.value],
          );
          expect(payloadRow.serde).toEqual(expectedSerde);
          const fixedLen = /^\[(?:String|u8); (\d+)\]$/.exec(/^Option<(.+)>$/.exec(field.type)?.[1] ?? field.type); // Option preserves the fixed-array length constraint.
          expect(payloadRow.len).toBe(fixedLen === null ? undefined : Number(fixedLen[1]));
        });
      });
    }
  });

  it('a flattened struct-variant member evicts the externally tagged enum', () => {
    // Control: the clarified rule excludes ANY `flatten`, including on a struct-variant FIELD
    // (its serde facts change the member wire grammar). Adding `flatten` to a VisibilityState
    // variant member must make the enum inadmissible in the fixed point, so it is no longer
    // selected/emitted (generation does NOT abort: `extEnumAdmissible` fails closed).
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const entry = mutated.types['VisibilityState']!;
    const pending = entry.variants!.find((variant) => variant.wire === 'pending')!;
    expect(pending.shape).toBe('struct');
    const field = pending.fields![0]!;
    expect((field.serde ?? []).some((fact) => fact.name === 'flatten')).toBe(false);
    (field as unknown as { serde: { name: string; value?: string }[] }).serde = [
      ...(field.serde ?? []),
      { name: 'flatten' },
    ];
    const generated = generateNestedTables(mutated) as unknown as string;
    expect(generated).not.toBe(committedNested);
    expect(generated.includes("'VisibilityState'")).toBe(false);
    // The mutated copy stays independent of the parsed snapshot.
    expect(JSON.stringify(mutated)).not.toBe(JSON.stringify(snapshot));
  });

  it('a mutated struct-variant member type drifts the externally tagged tables', () => {
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const entry = mutated.types['VisibilityState']!;
    const pending = entry.variants!.find((variant) => variant.wire === 'pending')!;
    (pending.fields![0] as { type: string }).type = 'u32';
    expect(generateNestedTables(mutated)).not.toBe(committedNested);
    expect(JSON.stringify(mutated)).not.toBe(JSON.stringify(snapshot));
  });

  it('the NEWTYPE-variant rows are read from the snapshot, not hard-coded (round C4c-1)', () => { // the mutated externally tagged enum VARIANT LIST drift control moved to `ids-c4gh-mirror.test.ts`
    // The committed NumDto table derives BOTH the newtype flag and the inner
    // member row from the snapshot (variant wire name, single member wire
    // '0', terminal tag of the inner type).
    const committed = committedNested;
    const numDtoEntry = snapshot.types['NumDto']!;
    const intVariant = numDtoEntry.variants!.find((variant) => variant.wire === 'Int')!;
    expect(intVariant.shape).toBe('newtype');
    expect(intVariant.fields![0]!.type).toBe('i64');
    expect(committed.includes("'NumDto': Object.freeze({")).toBe(true);
    expect(committed.includes("wire: 'Int', unit: false, newtype: true")).toBe(true);
    // Mutating the INNER TYPE of the newtype variant changes exactly that
    // member row in the regenerated text (a hard-coded table would not).
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const entry = mutated.types['NumDto']!;
    const variants = entry.variants!.map((variant) =>
      variant.wire === 'Int'
        ? {
            ...variant,
            fields: [{ ...variant.fields![0]!, type: 'bool' }],
          }
        : variant,
    );
    mutated.types['NumDto'] = { ...entry, variants };
    const generated = generateNestedTables(mutated) as unknown as string;
    expect(generated).not.toBe(committed);
    expect(generated.includes("wire: 'Int', unit: false, newtype: true")).toBe(true);
    expect(generated.includes("wire: '0', type: 'bool', option: false, serde: []")).toBe(true);
  });

  it('a NEWTYPE variant with more than one member fails the generation closed', () => {
    // Fail-closed control: a snapshot copy whose `NumDto::Int` variant grows
    // a second member is not a Rust newtype variant any more; the generator
    // must abort instead of guessing a grammar.
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const entry = mutated.types['NumDto']!;
    const variants = entry.variants!.map((variant) =>
      variant.wire === 'Int'
        ? {
            ...variant,
            fields: [...variant.fields!, { ...variant.fields![0]!, wire: 'extra' }],
          }
        : variant,
    );
    mutated.types['NumDto'] = { ...entry, variants };
    expect(() => generateNestedTables(mutated)).toThrowError(/exactly one member/);
  });

  it('a demoted externally tagged enum leaves both its table and dependent selections', () => {
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    mutated.types['VisibilityWait'] = { ...mutated.types['VisibilityWait']!, impl: 'hand_written' };
    const generated = generateNestedTables(mutated) as unknown as string;
    expect(generated.includes("'VisibilityWait'")).toBe(false);
    expect(generated).not.toBe(committedNested);
  });
});
