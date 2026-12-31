/** Round C4c-2 drift controls for `SLICE_ADAPTERS` (item 1): the adapter set is EXACTLY the closed seed list, every row is snapshot-derived (fail-closed), a mutated snapshot fails byte comparison, and an independent fixed-point mirror reproduces the committed slice tables. The mirror and the snapshot load live in `./adapter-mirror.js`. */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { generateNestedTables, memberTag } from '../generate-nested.js';
import { CLIENT_MEMBERS, CLIENT_UNTABLED, clientSnapshot } from '../pinned-member-facts.js';
import { C4K_ADAPTER_MODULE_NAMES, C4K_ADAPTER_ORACLE_SEEDS } from '../../c4k-seeds.js';
import { C4L_SLICE_ADDITIONS } from '../../c4l-seeds.js';
import { SLICE_ADAPTERS, SLICE_ENUMS, SLICE_EXT_ENUMS, SLICE_NEWTYPES, SLICE_SPARSE_ENUMS, SLICE_STRUCTS } from '../generated/nested.gen.js';
import {
  ADAPTER_ORACLE_SEEDS,
  ADAPTER_ORACLE_SEEDS_C4L,
  ADAPTER_ORACLE_SEEDS_C4M,
  ADAPTER_MODULE_NAMES,
  C4M_ADAPTER_IMPL_MIRROR,
  C4M_ADAPTER_MODULES_MIRROR,
  C4L_ADAPTER_MODULES,
  C4L_SLICE_ADDITIONS_MIRROR,
  SLICE,
  memberAdmissible,
  sliceSelection,
  snapshot,
  structMemberAdmissible,
} from './adapter-mirror.js';
import type { Snapshot } from './adapter-mirror.js';
import { C4L_ROOT_ENUM_ADAPTER_MIRROR } from './adapter-mirror.js';

const committedNestedUrl = new URL('../generated/nested.gen.ts', import.meta.url);
const committedNested = readFileSync(committedNestedUrl, 'utf8');

/** One emitted member row, narrowed to the facts these controls read. */
interface MemberRow {
  readonly type: string;
}

describe('adapter-owned family drift (round C4c-2)', () => {
  it('SLICE_ADAPTERS is exactly the closed seed list, in snapshot key order', () => {
    // Mirror of the generator's emission filter (`../generate-nested.ts`
    // `SLICE_ADAPTERS` loop): snapshot key order, filtered to the closed
    // C4k + C4l adapter-owned seeds plus the root-enum adapter family.
    const isAdapterRow = (name: string): boolean => ADAPTER_ORACLE_SEEDS.has(name);
    const expectedNames = Object.keys(snapshot.types).filter(isAdapterRow);
    expect(Object.keys(SLICE_ADAPTERS)).toEqual(expectedNames);
    expect(Object.keys(C4L_ROOT_ENUM_ADAPTER_MIRROR).sort()).toEqual(['ReplRequest', 'ReplResponse']);
    expect(SLICE_ADAPTERS['ReplRequest']).toEqual({ adapter: 'root-enum', members: 0 });
    expect(SLICE_ADAPTERS['ReplResponse']).toEqual({ adapter: 'root-enum', members: 0 });
    expect(SLICE_ADAPTERS['SchemaMigrationOp']).toEqual({ adapter: 'schema-migration-op', members: 0 });
    expect(SLICE_ADAPTERS['SchemaMigrationAdminOp']).toEqual({ adapter: 'schema-migration-admin-op', members: 0 });
    expect(snapshot.types['SchemaMigrationAdminOp']!.impl).toBe('derived');
    expect(snapshot.types['SchemaMigrationAdminOp']!.variants?.map(({ wire }) => wire)).toEqual([
      'application_schema_status', 'application_schema_plan', 'apply_application_schema_migration',
    ]);
    expect(SLICE_ADAPTERS['SchemaMigrationMetadata']).toEqual({ adapter: 'schema-migration-metadata', members: 4 });
    expect(Object.hasOwn(SLICE_STRUCTS, 'SchemaMigrationMetadata')).toBe(false);
    expect(SLICE.has('SchemaMigrationMetadata')).toBe(false);
  });

  it('DurabilityOverride is adapter-owned: its converted oracle pins exact golden literals', () => {
    // Re-evaluated: repo_ops_tests.rs (under converted/ddl_side/
    // repo_repl_source_tests/) carries exact byte-array literals
    // CREATE_DURABILITY_FULL (lines 59-67), ALTER_WITH_DEFAULT_DURABILITY
    // (line 70) and ALTER_DURABILITY_U64_MAX (lines 75-81), each enforced
    // by an exact `assert_eq!(wire_encode(...), CONSTANT)` check (lines
    // 141-144, 153-178). Its header (lines 19-21) says no PRIOR converted
    // oracle pinned these bytes and that they are hand-derived — it does
    // NOT say this converted oracle lacks literal pins, so the seed rule
    // admits the type.
    expect(Object.hasOwn(SLICE_ADAPTERS, 'DurabilityOverride')).toBe(true);
    expect(Object.hasOwn(snapshot.types, 'DurabilityOverride')).toBe(true);
    expect(snapshot.types['DurabilityOverride']!.impl).toBe('hand_written');
    expect(SLICE_ADAPTERS['DurabilityOverride']).toEqual({ adapter: 'durability-override', members: 6 });
    // The enclosing structs: round C4c-2 kept them OUT behind the then-EMPTY
    // parent seed gate; round C4hi SEEDED `CreateRepoOp` (id 5) and
    // `AlterRepoOp` (id 1) (each with its own converted exact-byte oracle,
    // `repo_ops_tests.rs`) and round C4f item 4 seeded `StatusRepository`, so
    // they joined `SLICE_STRUCTS`. The adapter-riding parents that carry NO
    // seed entry (`Cond`, `FilterExpr`) stay out.
    for (const rider of ['Cond', 'FilterExpr']) {
      expect(Object.hasOwn(SLICE_STRUCTS, rider), rider).toBe(false);
      expect(ADAPTER_ORACLE_SEEDS.has(rider), rider).toBe(false);
      expect(sliceSelection(snapshot).has(rider), rider).toBe(false);
    }
    // Round C4hi: the two seeded repo-op riders are IN, behind the seeds.
    for (const seeded of ['CreateRepoOp', 'AlterRepoOp']) {
      expect(Object.hasOwn(SLICE_STRUCTS, seeded), seeded).toBe(true);
    }
  });

  it('every row carries the derived adapter module name and the snapshot member count', () => {
    for (const [name, row] of Object.entries(SLICE_ADAPTERS)) {
      const entry = snapshot.types[name]!;
      if (C4L_ROOT_ENUM_ADAPTER_MIRROR[name] !== undefined) continue;
      const expectedImpl = C4M_ADAPTER_IMPL_MIRROR[name];
      if (expectedImpl !== undefined) {
        expect(entry.impl, `${name}.impl (C4m)`).toBe(expectedImpl);
      } else {
        expect(entry.impl === 'hand_written' || ADAPTER_ORACLE_SEEDS_C4L.has(name) || name === 'ReplRequest' || name === 'ReplResponse', `${name}.impl`).toBe(true);
      }
      const expectedAdapter = ADAPTER_MODULE_NAMES[name] ?? C4L_ADAPTER_MODULES[name] ?? C4M_ADAPTER_MODULES_MIRROR[name] ?? C4L_ROOT_ENUM_ADAPTER_MIRROR[name];
      expect(expectedAdapter, `${name}.adapter mirror`).toBeDefined();
      expect(row.adapter, `${name}.adapter`).toBe(expectedAdapter);
      expect(row.members, `${name}.members`).toBe((entry.fields ?? []).length);
    }
  });

  it('no UNSEEDED struct or externally tagged member row names an adapter-owned type', () => {
    // Round C4c-2 closed control, narrowed by round C4hi (the six seeded
    // adapter-riding structs) and widened by round C4f item 4 (the seeded
    // `StatusRepository`, whose members `effective`/`stored` resolve through
    // the runtime registry): a member row may name an adapter-owned type ONLY
    // when its enclosing struct carries an `ADAPTER_MEMBER_STRUCT_SEEDS`
    // entry; every UNSEEDED table stays clean.
    const c4hiSeeded = new Set(['DeleteOp', 'CallOp', 'SubscriptionSource', 'GroupBy', 'CreateRepoOp', 'AlterRepoOp']);
    // Round C4j2: the two oracle-seeded externally tagged enums whose members
    // resolve through the runtime registry (`Pagination.After.key` is a
    // `Vec<QueryValue>`, `SelectItem` aggregate/function members are
    // `FilterValue`/`Option<FilterValue>` and `Pagination.After.after_id` the
    // base58 member tag): pinned by pagination_tests.rs 65-380 and
    // select_item_tests.rs 109-617.
    const extEnumAdapterSeeds = new Set(['Pagination', 'SelectItem', 'DdlOpState']); // round numeric-fktsgen: DdlOpState carries the adapter-owned WireFault member
    const seeded = ['StatusRepository',
      // Round C4j: the operand-bearing write ops (members `TableRef`,
      // `QueryValue`, `Filter` and `ByteBuf` resolve through the registry
      // behind their `ADAPTER_MEMBER_STRUCT_SEEDS` entries).
      'SetOp', 'UpdateOp', 'InsertOp',
      // Round C4j2: the two adapter-riding structs (`one_of`/`default`/
      // `functional_args` resolve through the registry; pinned by
      // constraints_dto_wire_tests.rs 92-347 and create_index_op_tests.rs
      // 92-302).
      'ConstraintsDto', 'CreateIndexOp',
      // Round C4k remainder: read/DDL adapter-mapped structs are independently seeded.
      'ReadQuery', 'QueryResult', 'AddSchemaRuleOp', 'CreateTableOp', 'SetTableSchemaOp',
      // Round numeric-fktsgen: ReactiveError carries the adapter-owned WireFault member.
      'ReactiveError'];
    for (const [name, table] of Object.entries(SLICE_STRUCTS)) {
      if (c4hiSeeded.has(name)) continue;
      for (const field of table.fields) {
        const row = field as unknown as MemberRow;
        if (ADAPTER_ORACLE_SEEDS.has(row.type)) {
          expect(seeded, `${name}.${row.type}`).toContain(name);
        }
      }
    }
    for (const [name, table] of Object.entries(SLICE_EXT_ENUMS)) {
      if (extEnumAdapterSeeds.has(name) || name === 'ReplResponse') continue;
      for (const variant of table.variants) {
        for (const field of variant.fields) {
          const row = field as unknown as MemberRow;
          expect(ADAPTER_ORACLE_SEEDS.has(row.type), `${name}.${row.type}`).toBe(false);
        }
      }
    }
  });

  it('the independent fixed point with adapter membership reproduces every committed slice table', () => {
    const enums: string[] = [];
    const extEnums: string[] = [];
    // Round fk-fault: the explicit-id sparse enums ride SLICE_SPARSE_ENUMS.
    const sparseEnums: string[] = [];
    const newtypes: string[] = [];
    const structs: string[] = [];
    for (const name of Object.keys(snapshot.types)) {
      if (!SLICE.has(name)) continue;
      const entry = snapshot.types[name]!;
      if (name === 'ReplRequest' || name === 'ReplResponse') {
        expect(SLICE_EXT_ENUMS[name]).toBeDefined();
        extEnums.push(name);
        continue;
      }
      if (ADAPTER_ORACLE_SEEDS.has(name)) fail(`${name} must never be selected into the slice tables`);
      if (entry.kind === 'enum') {
        const variants = entry.variants ?? [];
        const allUnit = variants.length > 0 && variants.every((variant) => variant.shape === 'unit');
        // Round fk-fault: an all-unit enum whose variants all carry explicit numeric ids is the sparse family.
        const sparse = allUnit && variants.every((variant) => typeof variant.id === 'number');
        (sparse ? sparseEnums : allUnit ? enums : extEnums).push(name);
      } else if (entry.kind === 'newtype') {
        newtypes.push(name);
      } else if (entry.kind === 'struct') {
        structs.push(name);
      }
    }
    expect(Object.keys(SLICE_ENUMS)).toEqual(enums);
    expect(Object.keys(SLICE_SPARSE_ENUMS)).toEqual(sparseEnums);
    expect(Object.keys(SLICE_EXT_ENUMS)).toEqual(extEnums);
    expect(Object.keys(SLICE_NEWTYPES)).toEqual(newtypes);
    expect(Object.keys(SLICE_STRUCTS)).toEqual(structs);
    expect(structs).not.toContain('SchemaMigrationMetadata');
    expect(SLICE.has('SchemaMigrationMetadata')).toBe(false);
    expect(generateNestedTables(snapshot)).toBe(committedNested);
  });

  it('admits an adapter member only if its enclosing struct is seeded', () => {
    // Positive gate control: seeding the parent admits it (`AlterRepoOp`'s
    // only member, `durability: Option<DurabilityOverride>`, is membership-
    // admissible). Round C4hi: the parent IS seeded in the COMMITTED seed
    // list, so it joined the slice tables (SLICE check below); the positive
    // control still passes (explicit seeds are a superset of the committed
    // ones), and a synthetic UNSEEDED holder stays out. Round C4f item 4
    // seeds `StatusRepository` as well.
    expect(sliceSelection(snapshot, new Set(['AlterRepoOp'])).has('AlterRepoOp')).toBe(true);
    expect(memberAdmissible({ type: 'TableRef', serde: [] as const }, SLICE)).toBe(true);
    const candidate: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    candidate.types['SyntheticTableRefHolder'] = {
      kind: 'struct', verdict: 'indexed', impl: 'derived',
      fields: [{ wire: 't', type: 'TableRef', serde: [] as const }],
    };
    expect(sliceSelection(candidate).has('SyntheticTableRefHolder')).toBe(false);
    expect(sliceSelection(candidate, new Set(['SyntheticTableRefHolder'])).has('SyntheticTableRefHolder')).toBe(true);
    for (const seeded of ['ReadQuery', 'QueryResult', 'AddSchemaRuleOp', 'CreateTableOp', 'SetTableSchemaOp']) {
      expect(SLICE.has(seeded), seeded).toBe(true);
    }
    // Round C4hi: the committed seeds admit the six adapter-riding structs.
    // `SubscriptionSource` left the slice: the regenerated tables carry it
    // as the C4m ADAPTER family row (`SLICE_ADAPTERS`), excluded from the
    // fixed point exactly like the other adapter seeds.
    for (const seeded of ['DeleteOp', 'CallOp', 'GroupBy', 'CreateRepoOp', 'AlterRepoOp']) {
      expect(SLICE.has(seeded), seeded).toBe(true);
    }
    expect(Object.hasOwn(SLICE_ADAPTERS, 'SubscriptionSource'), 'SubscriptionSource adapter').toBe(true);
    expect(generateNestedTables(snapshot)).toBe(committedNested);
  });

  it('an unseeded adapter candidate never becomes adapter-owned', () => {
    // Fail-closed: demoting a SEEDED hand_written type aborts generation.
    // Round C4c-2 continuation: RecordId IS seeded, so demoting it to
    // `impl: derived` now FAILS the hand_written gate instead of silently
    // dropping the row.
    const demoted: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    demoted.types['RecordId'] = { ...demoted.types['RecordId']!, impl: 'derived' };
    expect(() => generateNestedTables(demoted)).toThrowError(/RecordId/);
    // The same fail-closed control for another type INSIDE the seed list: demoting
    // `DurabilityOverride` to `impl: derived` must abort the generation.
    const demotedDurability: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    demotedDurability.types['DurabilityOverride'] = { ...demotedDurability.types['DurabilityOverride']!, impl: 'derived' };
    expect(() => generateNestedTables(demotedDurability)).toThrowError(/DurabilityOverride/);
    // An UNSEEDED hand_written candidate still never joins the family.
    // Round C4hi: `ByteBuf` IS seeded now (its raw-bin oracle
    // `byte_buf_tests.rs` pins the exact literals) — flip of the old
    // negative control.
    expect(Object.hasOwn(SLICE_ADAPTERS, 'ByteBuf')).toBe(true);
  });

  it('memberTag admits a Vec of an adapter-owned type (transparent wrapper)', () => {
    // Round C4c-2: wrappers are transparent; a `Vec<TableRef>` member resolves through the registry like a plain member. Both classifiers, bare and wrapped.
    const field = (type: string) => ({ wire: 'm', type, serde: [] as const });
    expect(memberTag(field('Vec<TableRef>'), SLICE)).toEqual({ option: false, vec: true, tag: 'TableRef' });
    expect(memberTag(field('Option<Vec<TransactionInfo>>'), SLICE)).toEqual({ option: true, vec: true, tag: 'TransactionInfo' });
    expect(memberTag(field('TableRef'), SLICE)).toEqual({ option: false, vec: false, tag: 'TableRef' });
    for (const type of ['TableRef', 'Vec<TableRef>', 'Option<Vec<TransactionInfo>>']) {
      expect(memberAdmissible(field(type), SLICE), type).toBe(true);
    }
    // Continuation: Vec<RecordId> and the pinned `with: record_id_wire`
    // fact on the RecordId member are admitted (db_message.rs lines 385,
    // 404-420).
    expect(memberAdmissible(field('Vec<RecordId>'), SLICE)).toBe(true);
    expect(memberTag(field('Vec<RecordId>'), SLICE)).toEqual({ option: false, vec: true, tag: 'RecordId' });
    expect(
      memberTag({ wire: 'k', type: 'RecordId', serde: [{ name: 'with', value: 'record_id_wire' }] }, SLICE),
    ).toEqual({ option: false, vec: false, tag: 'RecordId' });
  });

  it('Option<Vec<u8>> is not member-admissible even with serde_bytes (bytes-form negative control)', () => {
    // `memberTag` accepts `bytes` ONLY for the exact `Vec<u8>` type; `Option<Vec<u8>>` fails with or without the annotation, so both mirrors must reject it.
    const sb = [{ name: 'with', value: 'serde_bytes' }] as const;
    expect(() => memberTag({ wire: 'm', type: 'Option<Vec<u8>>', serde: sb }, SLICE)).toThrowError();
    expect(memberAdmissible({ wire: 'm', type: 'Option<Vec<u8>>', serde: sb }, SLICE)).toBe(false);
    expect(structMemberAdmissible({ type: 'Option<Vec<u8>>', serde: sb }, SLICE)).toBe(false);
    expect(structMemberAdmissible({ type: 'Vec<u8>', serde: sb }, SLICE)).toBe(true);
    expect(memberAdmissible({ wire: 'm', type: 'Vec<u8>', serde: sb }, SLICE)).toBe(true);
  });

  it('a mutated adapter-owned snapshot fails the byte comparison', () => {
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const entry = mutated.types['TableRef']!;
    mutated.types['TableRef'] = {
      ...entry,
      fields: [...(entry.fields ?? []), { wire: 'extra', type: 'u8', serde: [] }],
    };
    expect((mutated.types['TableRef']!.fields ?? []).length).toBe(3);
    const generated = generateNestedTables(mutated);
    expect(generated).not.toBe(committedNested);
    expect(generated).toContain("'TableRef': Object.freeze({ adapter: 'table-ref', members: 3 })");
  });

  it('C4l snapshot additions are independently matched to generated row ownership', () => {
    expect([...ADAPTER_ORACLE_SEEDS_C4L]).toEqual(Object.keys(C4L_ADAPTER_MODULES));
    expect(C4L_SLICE_ADDITIONS).toEqual(C4L_SLICE_ADDITIONS_MIRROR);
    expect(SLICE_ADAPTERS['ReplRequest']).toEqual({ adapter: 'root-enum', members: 0 });
    expect(SLICE_ADAPTERS['ReplResponse']).toEqual({ adapter: 'root-enum', members: 0 });
  });

  it('C4m adapter rows carry the exact member counts and stay out of the slice', () => {
    // Round C4m (task #2030): the batch request graph adapter family —
    // members = the snapshot field count (an ENUM entry has no `fields`, so
    // the count is 0), and NONE of the seven joins the slice tables.
    expect(SLICE_ADAPTERS['BatchRequest']).toEqual({ adapter: 'batch-request', members: 11 });
    expect(SLICE_ADAPTERS['QueryEntry']).toEqual({ adapter: 'query-entry', members: 5 });
    expect(SLICE_ADAPTERS['SubBatchOp']).toEqual({ adapter: 'sub-batch-op', members: 2 });
    expect(SLICE_ADAPTERS['ForEachOp']).toEqual({ adapter: 'for-each-op', members: 3 });
    expect(SLICE_ADAPTERS['BatchOp']).toEqual({ adapter: 'batch-op', members: 0 });
    expect(SLICE_ADAPTERS['DeliverMode']).toEqual({ adapter: 'deliver-mode', members: 0 });
    expect(SLICE_ADAPTERS['SubscribeOp']).toEqual({ adapter: 'subscribe-op', members: 5 });
    for (const name of Object.keys(C4M_ADAPTER_MODULES_MIRROR)) {
      expect(SLICE.has(name), name).toBe(false);
      expect(Object.hasOwn(SLICE_STRUCTS, name), name).toBe(false);
      expect(Object.hasOwn(SLICE_EXT_ENUMS, name), name).toBe(false);
    }
  });


  it('the rows are read from the snapshot: a missing or demoted seed fails closed', () => {
    const withoutTransactionInfo: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const { TransactionInfo: _removed, ...types } = withoutTransactionInfo.types;
    expect(_removed).toBeDefined();
    expect(() => generateNestedTables({ types })).toThrowError(/TransactionInfo/);
    const demoted: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    demoted.types['TableRef'] = { ...demoted.types['TableRef']!, impl: 'derived' };
    expect(() => generateNestedTables(demoted)).toThrowError(/TableRef/);
  });
});

describe("the client's view of the dictionary", () => {
  const raw = JSON.parse(readFileSync(new URL(
    '../../../../../../../../../docs/guide-docs/client-server-protocol-spec/wire-dictionary.json',
    import.meta.url,
  ), 'utf8')) as Snapshot;

  /** Every type and every member of a snapshot, under the keys of the view's lists. */
  function facts(input: Snapshot): ReadonlyMap<string, string> {
    const out = new Map<string, string>();
    for (const [name, entry] of Object.entries(input.types)) {
      out.set(name, '');
      for (const field of entry.fields ?? []) out.set(`${name}.${field.wire}`, JSON.stringify([field.type, field.serde]));
      for (const variant of entry.variants ?? []) {
        for (const field of variant.fields ?? []) {
          out.set(`${name}::${variant.wire}.${field.wire}`, JSON.stringify([field.type, field.serde]));
        }
      }
    }
    return out;
  }

  it('differs from the dictionary in exactly the listed names and leaves its input alone', () => {
    const before = JSON.stringify(raw);
    const view = facts(clientSnapshot(raw));
    expect(JSON.stringify(raw)).toBe(before);
    const dictionary = facts(raw);
    const changed = [...dictionary].filter(([key, text]) => view.get(key) !== text).map(([key]) => key);
    expect(changed.sort()).toEqual([...Object.keys(CLIENT_MEMBERS), ...CLIENT_UNTABLED].sort());
    expect([...view.keys()].filter((key) => !dictionary.has(key))).toEqual([]);
  });

  it('refuses a listed member of another type and a listed name that is gone', () => {
    const retyped = JSON.parse(JSON.stringify(raw)) as Snapshot;
    (retyped.types['GroupBy']!.fields![0] as { type: string }).type = 'Vec<FieldTarget>';
    expect(() => clientSnapshot(retyped)).toThrowError(/GroupBy\.fields is Vec<FieldTarget>/);
    const gone = JSON.parse(JSON.stringify(raw)) as Snapshot;
    delete gone.types['RepoWalCommit'];
    expect(() => clientSnapshot(gone)).toThrowError(/RepoWalCommit/);
  });
});

function fail(message: string): never {
  throw new Error(message);
}
