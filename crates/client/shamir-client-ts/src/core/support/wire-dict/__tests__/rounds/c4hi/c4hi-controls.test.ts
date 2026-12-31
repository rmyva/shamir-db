/**
 * Round C4hi controls (task #2116): the drift/mirror/exhaustiveness
 * controls of the six seeded adapter-riding structs and the `ByteBuf`
 * adapter — the committed-table counts, the generator-wide widening gates,
 * the default-decode canonical re-encodes over the omission frames, the
 * wrong-shape test per type, and the oracle-exact reject classes of the
 * newly appended shared JSON vectors.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { generateNestedTables, memberTag } from '../../../ids/generate-nested.js';
import { clientSnapshot } from '../../../ids/pinned-member-facts.js';
import { SLICE_ADAPTERS, SLICE_STRUCTS } from '../../../ids/generated/nested.gen.js';
import { ADAPTERS } from '../../../adapters/index.js';
import { getAdapter } from '../../../adapters/registry.js';
import { BYTE_BUF_ADAPTER } from '../../../adapters/impl/c4hi/byte-buf.js';
import { WireStrictError } from '../../../primitives/errors.js';
import { StrictReader } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';
import { isSliceStruct, readSliceValue, writeSliceValue, sliceDepthBudget } from '../../../root/nested.js';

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

const committedNestedUrl = new URL('../../../ids/generated/nested.gen.ts', import.meta.url);
const committedNested = readFileSync(committedNestedUrl, 'utf8');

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

/** One generated member row, narrowed to the facts these controls read. */
interface MemberRow {
  readonly index: number;
  readonly wire: string;
  readonly type: string;
  readonly option: boolean;
  readonly vec?: true;
  readonly dv?: unknown;
}

/** Assert a hex frame is rejected with exactly the given error class. */
function expectRejected(hex: string, type: string, kind: WireStrictError['kind']): void {
  const depth = sliceDepthBudget();
  try {
    const reader = new StrictReader(bytesOfHex(hex));
    readSliceValue(reader, type, depth);
    reader.finish();
    expect.unreachable(`${hex} over ${type} must be rejected`);
  } catch (error) {
    expect(error, `${hex} over ${type}`).toBeInstanceOf(WireStrictError);
    expect((error as WireStrictError).kind, `${hex} over ${type}`).toBe(kind);
  }
}

describe('round C4hi slice additions: closed covered set and generated tables', () => {
  it('the six seeded structs are exactly the round additions, in snapshot key order', () => {
    const structKeys = Object.keys(SLICE_STRUCTS);
    // `SubscriptionSource` left the struct table: the regenerated tables
    // own it as the C4m ADAPTER family row (`SLICE_ADAPTERS`), so the six
    // list narrows to five structs plus the adapter-owned member.
    for (const name of ['DeleteOp', 'CallOp', 'GroupBy', 'CreateRepoOp', 'AlterRepoOp']) {
      expect(structKeys, name).toContain(name);
    }
    expect(Object.hasOwn(SLICE_ADAPTERS, 'SubscriptionSource'), 'SubscriptionSource adapter').toBe(true);
    // Snapshot-key-order positions of the six new keys (indices into the
    // committed struct table; the snapshot key order is UpdateSelect,
    // DeleteSelect, InsertSelect, DeleteOp, CallOp, SubscriptionSource,
    // UnsubscribeOp, GroupBy, ..., CreateDbOp, DropDbOp, CreateRepoOp,
    // DropRepoOp, AlterRepoOp, RenameRepoOp).
    expect(structKeys.indexOf('DeleteOp')).toBe(structKeys.indexOf('InsertSelect') + 4); // C4j adds UpdateOp and SetOp in between and round fkts5 ADMITS `InsertOp` as the strict-numeric slice struct (snapshot key order: InsertSelect, InsertOp, UpdateOp, SetOp, DeleteOp)
    expect(structKeys.indexOf('CallOp')).toBe(structKeys.indexOf('DeleteOp') + 2); // round 373 (`InsertOp.on_conflict` wire closure) adds `InsertConflict` in between (pure snapshot insertion right after `WriteResult`)
    // Round C4k remainder inserts `ReadQuery` and `Select` between
    // `UnsubscribeOp` and `GroupBy` (pure snapshot key order: UnsubscribeOp,
    // ReadQuery, Select, ... — both admitted by the C4k remainder closure),
    // so `GroupBy` sits three keys past `UnsubscribeOp`.
    expect(structKeys.indexOf('GroupBy')).toBe(structKeys.indexOf('UnsubscribeOp') + 3);
    expect(structKeys.indexOf('CreateRepoOp')).toBe(structKeys.indexOf('DropDbOp') + 1);
    expect(structKeys.indexOf('AlterRepoOp')).toBe(structKeys.indexOf('DropRepoOp') + 1);
    // Lower bound per brief: 97 + the six round additions (103); later
    // rounds (C4f cheap-union) may append more structs.
    expect(structKeys.length).toBeGreaterThanOrEqual(103);
  });

  it('every new struct member table row is read from the snapshot', () => {
    const expectedRows: Readonly<Record<string, readonly { wire: string; type: string; vec?: boolean; dv?: unknown }[]>> = {
      DeleteOp: [
        { wire: 'delete_from', type: 'TableRef' },
        { wire: 'where', type: 'Filter' }, // the `rename` applies to the NAMED form only; the wire name IS `where`
        { wire: 'select', type: 'DeleteSelect', dv: null },
        { wire: 'expected_version', type: 'u64', dv: null },
      ],
      CallOp: [
        { wire: 'call', type: 'string' },
        { wire: 'params', type: 'FilterValue', vec: true, dv: [] },
        { wire: 'repo', type: 'string', dv: 'main' },
      ],
      // `SubscriptionSource` reads through the C4m adapter now (the
      // regenerated tables carry it as `SLICE_ADAPTERS['subscription-source']`,
      // members 3), not as a struct row.
      GroupBy: [
        { wire: 'fields', type: 'string-array', vec: true },
        { wire: 'having', type: 'Filter', dv: null },
      ],
      CreateRepoOp: [
        { wire: 'create_repo', type: 'string' },
        { wire: 'engine', type: 'string', dv: null },
        { wire: 'path', type: 'string', dv: null },
        { wire: 'tables', type: 'string-array', dv: [] },
        { wire: 'if_not_exists', type: 'bool', dv: false },
        { wire: 'durability', type: 'DurabilityOverride', dv: null },
      ],
      AlterRepoOp: [
        { wire: 'alter_repo', type: 'string' },
        { wire: 'durability', type: 'DurabilityOverride', dv: null },
      ],
    };
    for (const [name, rows] of Object.entries(expectedRows)) {
      const table = (SLICE_STRUCTS as unknown as Readonly<Record<string, unknown>>)[name] as {
        deny: boolean;
        fields: readonly MemberRow[];
      };
      expect(table.deny, `${name}.deny`).toBe(true);
      expect(table.fields.map((row) => ({ wire: row.wire, type: row.type, vec: row.vec === true ? true : undefined, dv: row.dv }))).toEqual(rows);
    }
  });

  it('the Vec<FieldPath> widening is exact and fail-closed', () => {
    // GroupBy.fields is the ONLY `Vec<FieldPath>` member of the snapshot;
    // the widening admits the exact alias-element form as vec:true over the
    // `string-array` tag, never the bare alias (which keeps its plain
    // non-vec rule) and never any other Vec-of-alias spelling.
    const slice = new Set<string>();
    const field = (type: string, serde: { name: string; value?: string }[] = []) => ({ wire: 'f', type, serde });
    expect(memberTag(field('Vec<FieldPath>'), slice)).toEqual({ option: false, vec: true, tag: 'string-array' });
    expect(memberTag(field('Option<Vec<FieldPath>>'), slice)).toEqual({ option: true, vec: true, tag: 'string-array' });
    expect(memberTag(field('FieldPath'), slice)).toEqual({ option: false, vec: false, tag: 'string-array' });
    expect(() => memberTag(field('Vec<FieldRoute>'), slice)).toThrowError();
    expect(generateNestedTables(loadSnapshot())).toBe(committedNested);
  });

  it('renaming the GroupBy.fields wire (retaining Vec<FieldPath>) evicts GroupBy: the member-level pair gate', () => {
    // The member-level pair gate (`VEC_FIELD_PATH_MEMBER_SEEDS` in
    // `./nested-seeds.ts`, keyed by the exact `GroupBy.fields`
    // owner/member pair): `GroupBy` also carries `STRUCT_ORACLE_SEEDS` and
    // `ADAPTER_MEMBER_STRUCT_SEEDS` entries, so BOTH type-wide gates alone
    // still admit it after the rename — ONLY the exact pair key going
    // unseeded evicts the struct and changes the generated output. This
    // regression fails if the pair gate is removed.
    const mutated = loadSnapshot() as {
      types: Record<string, { fields?: { wire: string; type: string }[] }>;
    };
    const entry = mutated.types['GroupBy']!;
    const fields = entry.fields!.map((field) =>
      field.wire === 'fields' && field.type === 'Vec<FieldPath>'
        ? { ...field, wire: 'fields_renamed' }
        : field,
    );
    expect(fields.some((field) => field.wire === 'fields_renamed' && field.type === 'Vec<FieldPath>')).toBe(true);
    mutated.types['GroupBy'] = { ...entry, fields };
    const generated = generateNestedTables(mutated);
    expect(generated.includes("'GroupBy'")).toBe(false);
    expect(generated).not.toBe(committedNested);
  });

  it('the ByteBuf adapter row joins the closed family and the registry', () => {
    const keys = Object.keys(SLICE_ADAPTERS);
    // Snapshot key order: ByteBuf is followed by the numeric-round `DVal`
    // and `WireFault` adapter rows (the generated family tail).
    expect(keys.slice(-3)).toEqual(['ByteBuf', 'DVal', 'WireFault']);
    expect(SLICE_ADAPTERS['ByteBuf']).toEqual({ adapter: 'byte-buf', members: 1 });
    expect(Object.keys(ADAPTERS).sort()).toEqual(Object.keys(SLICE_ADAPTERS).sort());
    expect(getAdapter('ByteBuf')).toBe(BYTE_BUF_ADAPTER);
    expect(getAdapter('DVal').typeName).toBe('DVal');
    expect(getAdapter('WireFault').typeName).toBe('WireFault');
  });

  it('an unseeded adapter-riding struct still stays out (mutated snapshot)', () => {
    const mutated = loadSnapshot();
    mutated.types['SyntheticDeleteHolder'] = {
      kind: 'struct', verdict: 'indexed', impl: 'derived',
      serde: [{ name: 'deny_unknown_fields' }],
      fields: [{ wire: 'table', type: 'TableRef', serde: [] }],
    };
    const generated = generateNestedTables(mutated);
    expect(generated.includes("'SyntheticDeleteHolder'")).toBe(false);
  });
});

describe('round C4hi: omission defaults and canonical re-encodes', () => {
  const DEPTH = sliceDepthBudget();

  it('DeleteOp with both Option members omitted re-encodes the oracle both-skipped frame', () => {
    // Round fkts5: Filter Target segments are FIELD-ID integers (nonzero u64), never strings.
    const empty: Record<string, unknown> = { delete_from: { repo: 'main', table: 'users' }, where: { variant: 'eq', field: [1], value: { variant: 'String', value: 'y' } } };
    const writer = new WireWriter();
    writeSliceValue(writer, 'DeleteOp', empty, DEPTH);
    expect(hexOf(writer.finish())).toBe('8200a5757365727301810082009101018105a179'); // 20 bytes; recount #2: 40 hex digits, even
    const decoded = readSliceValue(new StrictReader(bytesOfHex('8200a5757365727301810082009101018105a179')), 'DeleteOp', DEPTH) as Record<string, unknown>;
    expect(decoded['select']).toBe(null);
    expect(decoded['expected_version']).toBe(null);
  });

  it('CallOp with empty params omitted applies the pinned defaults on decode and skips them on encode', () => {
    const omission: Record<string, unknown> = { call: 'fn' };
    const writer = new WireWriter();
    writeSliceValue(writer, 'CallOp', omission, DEPTH);
    // params skipped (Vec::is_empty), repo pinned "main": 82 00 a2 "fn" 02 a4 "main".
    // Recount #1: 11 bytes. Recount #2: 22 hex digits, even.
    expect(hexOf(writer.finish())).toBe('8200a2666e02a46d61696e');
    const decoded = readSliceValue(new StrictReader(bytesOfHex('8200a2666e02a46d61696e')), 'CallOp', DEPTH) as Record<string, unknown>;
    expect(decoded['params']).toEqual([]);
    expect(decoded['repo']).toBe('main');
  });

  it('GroupBy with an omitted having decodes null and re-encodes canonically', () => {
    const value = { fields: [[1]], having: null, output_slots: [0] };
    const writer = new WireWriter();
    writeSliceValue(writer, 'GroupBy', value, DEPTH);
    expect(hexOf(writer.finish())).toBe('8200919101029100'); // recount #2: 16 hex digits, even
    const decoded = readSliceValue(new StrictReader(bytesOfHex('8200919101029100')), 'GroupBy', DEPTH) as Record<string, unknown>;
    expect(decoded).toEqual({ fields: [[1]], having: null, output_slots: [0] });
    // The canonical re-encode of the field-1 + having frame is the oracle
    // golden (group_by_tests.rs; round numeric-fktsvec: Filter Target
    // segments are FIELD-ID integers and output_slots are required).
    const withHaving: Record<string, unknown> = { fields: [[1]], having: { variant: 'eq', field: [1], value: { variant: 'String', value: 'y' } }, output_slots: [0] };
    const writer2 = new WireWriter();
    writeSliceValue(writer2, 'GroupBy', withHaving, DEPTH);
    expect(hexOf(writer2.finish())).toBe('830091910101810082009101018105a179029100'); // recount #2: 40 hex digits, even
  });

  it('CreateRepoOp with every defaulted member omitted re-encodes CREATE_MINIMAL', () => {
    const omission: Record<string, unknown> = { create_repo: 'r' };
    const writer = new WireWriter();
    writeSliceValue(writer, 'CreateRepoOp', omission, DEPTH);
    expect(hexOf(writer.finish())).toBe('8100a172'); // 4 bytes; recount #2: 8 hex digits, even
  });

  it('AlterRepoOp with the durability member omitted re-encodes the decode-hole frame', () => {
    const omission: Record<string, unknown> = { alter_repo: 'r' };
    const writer = new WireWriter();
    writeSliceValue(writer, 'AlterRepoOp', omission, DEPTH);
    expect(hexOf(writer.finish())).toBe('8100a172'); // 4 bytes; recount #2: 8 hex digits, even
    // The DEFAULT durability (the all-None adapter value) re-encodes as the
    // fixmap(0) member of ALTER_WITH_DEFAULT_DURABILITY (repo_ops_tests.rs
    // line 70). Recount #1: 6 bytes. Recount #2: 12 hex digits, even.
    const withDefault: Record<string, unknown> = { alter_repo: 'r', durability: { wal_commit: null, wal_retention_max_bytes: null, on_wal_retention_exceeded: null, replication_serve: null } };
    const writer2 = new WireWriter();
    writeSliceValue(writer2, 'AlterRepoOp', withDefault, DEPTH);
    expect(hexOf(writer2.finish())).toBe('8200a1720180');
  });

  it('SubscriptionSource always emits the events member (default, no skip)', () => {
    const value: Record<string, unknown> = { table: { repo: 'main', table: 'users' }, filter: null, events: 'all' };
    const writer = new WireWriter();
    writeSliceValue(writer, 'SubscriptionSource', value, DEPTH);
    expect(hexOf(writer.finish())).toBe('8200a575736572730200'); // SOURCE_MINIMAL, 10 bytes; recount #2: 20 hex digits, even
    // Round fkts5 (source.rs 74-120): the custom numeric codec requires
    // member 0 (table) AND member 2 (events) — the id-2-less frame is the
    // `decode` class, NOT a default-filled hole (events has no decode
    // default; fail closed).
    expect(() => readSliceValue(new StrictReader(bytesOfHex('8100a57573657273')), 'SubscriptionSource', DEPTH))
      .toThrowError(expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }));
    const writer2 = new WireWriter();
    writeSliceValue(writer2, 'SubscriptionSource', value, DEPTH);
    expect(hexOf(writer2.finish())).toBe('8200a575736572730200');
  });
});

describe('round C4hi: wrong-shape tests and oracle-exact rejects', () => {
  const DEPTH = sliceDepthBudget();

  it('a scalar where the struct map is expected is decode for every new type', () => {
    for (const type of ['DeleteOp', 'CallOp', 'SubscriptionSource', 'GroupBy', 'CreateRepoOp', 'AlterRepoOp']) {
      expectRejected('01', type, 'decode'); // positive fixint at the struct site (1 byte)
      expectRejected('c0', type, 'decode'); // nil at the struct site (1 byte)
    }
  });

  it('the appended DeleteOp/CallOp/GroupBy reject vectors fail with the oracle classes', () => {
    // delete_op_tests.rs lines 213-221 (undeclared id 5 → decode) and
    // lines 227-233 (nil TableRef → invalid-shape via the adapter's own
    // EXTERNAL_ENUM_INVALID_SHAPE class).
    expectRejected('8500a57573657273018100820091a178018105a17902810091a16103070500', 'DeleteOp', 'decode'); // 31 bytes; recount #2: 62 hex digits, even (map(5) header 1 + delete_from key/table 7 + where key/Filter 13 + select key/map 6 + expected_version key/value 2 + unknown id5/nil 2 = 31)
    expectRejected('8400c0018100820091a178018105a17902810091a1610307', 'DeleteOp', 'invalid-shape'); // 24 bytes; recount #2: 48 hex digits, even
    // call_op_tests.rs lines 69-81.
    expectRejected('8400a2666e019181020702a46d61696e0300', 'CallOp', 'decode'); // 18 bytes; recount #2: 36 hex digits, even (fixmap4, 4 entries: 84;00;fixstr2"fn";01;fixarray1 02;07;02;fixstr4"main";03;00)
    expectRejected('82000102a46d61696e', 'CallOp', 'decode'); // 9 bytes; recount #2: 18 hex digits, even
    // group_by_tests.rs lines 90-96.
    expectRejected('82009002c0', 'GroupBy', 'decode'); // 5 bytes; recount #2: 10 hex digits, even
    expectRejected('c0', 'GroupBy', 'decode'); // 1 byte; recount #2: 2 hex digits, even
    // filter_value_tests.rs lines 125-133 pin FilterValue::Binary as an array
    // of two-element int arrays; the exact rejected subframe is the oracle's
    // own bytes `81 04 92 01 02` (map1/id4/array2/two fixints) from
    // filter_value_tests.rs lines 125-133, wrapped by the CallOp field ids
    // and fixstr("fn") from call_op_tests.rs lines 7-14,45-57. 12 bytes;
    // recount: map2 header 1 + key0/fixstr fn 4 + key1/array1 2 + FilterValue
    // map/id/array2/two fixints 5 = 12 bytes; 24 hex digits, even.
    expectRejected('8200a2666e01918104920102', 'CallOp', 'decode'); // 12 bytes; recount #2: 24 hex digits, even
    // filter_tests.rs line 354 pins a bare payload-variant id at the Filter
    // site as invalid-shape; the GroupBy having member bytes come from
    // group_by_tests.rs lines 26-29. 5 bytes; recount: map2 header 1 +
    // key0/empty array 2 + key1/bare id 2 = 5 bytes; 10 hex digits, even.
    expectRejected('8200900100', 'GroupBy', 'invalid-shape'); // 5 bytes; recount #2: 10 hex digits, even
  });

  it('the appended repo-op and subscription reject vectors fail with the oracle classes', () => {
    // repo_ops_tests.rs lines 232-250 (undeclared id 6, wrong create_repo
    // type, and the NESTED unknown DurabilityOverride member the adapter
    // itself rejects) and lines 277-295 (AlterRepoOp id 2 and the wrong
    // durability type — a STRING at the adapter site is `decode`).
    expectRejected('8200a17206c0', 'CreateRepoOp', 'decode'); // 6 bytes; recount #2: 12 hex digits, even
    expectRejected('8100c0', 'CreateRepoOp', 'decode'); // 3 bytes; recount #2: 6 hex digits, even
    expectRejected('8200a172058109c0', 'CreateRepoOp', 'decode'); // 8 bytes; recount #2: 16 hex digits, even
    expectRejected('8200a17202c0', 'AlterRepoOp', 'decode'); // 6 bytes; recount #2: 12 hex digits, even
    expectRejected('8200a17201a178', 'AlterRepoOp', 'decode'); // 7 bytes; recount #2: 14 hex digits, even
    // subscription_tests.rs lines 348-370 (undeclared id 3; nil at the
    // non-Option events enum site).
    expectRejected('8300a57573657273020003c0', 'SubscriptionSource', 'decode'); // 12 bytes; recount #2: 24 hex digits, even
    expectRejected('8200a5757365727302c0', 'SubscriptionSource', 'decode'); // 10 bytes; recount #2: 20 hex digits, even
    // subscription_tests.rs lines 395-403 pin a scalar (non-string-array)
    // TableRef at the SubscriptionSource source site as invalid-shape; the
    // non-Option events key 2 (EventMask::All) controls above are kept. 5
    // bytes; recount: map2 header 1 + key0/value 2 + key2/EventMask::All 2 =
    // 5 bytes; 10 hex digits, even.
    expectRejected('8200000200', 'SubscriptionSource', 'invalid-shape'); // 5 bytes; recount #2: 10 hex digits, even
  });

  it('the appended ByteBuf reject vectors fail with the decode class (byte_buf_tests.rs lines 75-89)', () => {
    expectRejected('810000', 'ByteBuf', 'decode'); // fixmap1 {0: 00}: 3 bytes; recount #2: 6 hex digits, even
    expectRejected('01', 'ByteBuf', 'decode'); // positive fixint scalar: 1 byte; recount #2: 2 hex digits, even
    expectRejected('c4020a0bff', 'ByteBuf', 'decode'); // bin8(2) 0a 0b + trailing ff: 5 bytes; recount #2: 10 hex digits, even
  });

  it('every appended reject vector is routed through a type the TS side owns', () => {
    const roundFamilies = ['DeleteOp', 'CallOp', 'GroupBy', 'CreateRepoOp', 'AlterRepoOp', 'SubscriptionSource'];
    const roundRejects = vectors.filter(
      (vector) => vector.kind === 'reject' && (roundFamilies.includes(vector.family) || vector.type === 'serde_bytes::ByteBuf'),
    );
    expect(roundRejects.length).toBe(24);
    for (const vector of roundRejects) {
      expect(vector.error, vector.name).toBeDefined();
      if (vector.type !== 'serde_bytes::ByteBuf') {
        // `SubscriptionSource` rides the C4m adapter family since the
        // regenerated tables, not the struct table.
        expect(isSliceStruct(vector.type) || Object.hasOwn(SLICE_ADAPTERS, vector.type), vector.type).toBe(true);
      }
    }
  });
});

/** A fresh copy of the dictionary in the client's view. */
function loadSnapshot(): { types: Record<string, unknown> } {
  return clientSnapshot(JSON.parse(readFileSync(snapshotUrl(), 'utf8')) as { types: Record<string, unknown> });
}

/** The snapshot URL, resolved relative to this test file. */
function snapshotUrl(): URL {
  // Ten ups: c4hi -> rounds -> __tests__ -> wire-dict -> support -> core ->
  // src -> shamir-client-ts -> client -> crates -> the worktree root.
  return new URL(
    '../../../../../../../../../../docs/guide-docs/client-server-protocol-spec/wire-dictionary.json',
    import.meta.url,
  );
}
