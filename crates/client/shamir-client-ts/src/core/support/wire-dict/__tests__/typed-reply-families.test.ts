/**
 * Task #454: the typed reply families 0/1/2/4/8 of the `QueryRecord`
 * adapter (`adapters/impl/c4k/{export-receipt-reply,changes-since-reply,
 * seed-status-reply}.ts`).
 *
 * Inputs are NEVER hand-copied bytes:
 * - the shared vector rows are read from `numeric_vectors.json`
 *   (`queryrecord-typed-*` and the `typed-reply-seed-status-*` rows);
 * - the envelope goldens of the export receipts and the changes-since
 *   response are parsed straight out of the Rust source
 *   (`read/tests/core/query_record_unit_tests.rs`
 *   `typed_export_records_use_numeric_golden_envelopes_and_roundtrip`), and
 *   the seed-status numeric bytes out of
 *   `read/tests/receipts/seed_status_tests.rs` (`h("...")` literals).
 *
 * Oracles: byte-exact decode + re-encode of every accept frame; the typed
 * error kind of every reject frame; the strictness controls (duplicate / missing
 * member, wrong types, bad enum ids, scalar payload at a struct site,
 * id 3 and the out-of-range ids, second envelope entries,
 * trailing bytes).
 */

import { readFileSync } from 'node:fs';

import { describe, expect, it } from 'vitest';

import { decodeDbResponse, encodeDbResponse } from '../root/response.js';
import '../root/index.js';
import { QUERY_RECORD_ADAPTER } from '../adapters/impl/c4k/query-record.js';
import { WireWriter } from '../primitives/writer.js';
import { WireStrictError } from '../primitives/errors.js';
import { REQUEST_DEPTH_BUDGET } from '../primitives/slice-depth.js';
import { MAX_SKIP_DEPTH, StrictReader } from '../primitives/reader.js';

const VECTORS_URL = new URL(
  '../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
);
const UNIT_TESTS_URL = new URL(
  '../../../../../../../query/shamir-query-types/src/read/tests/core/results/query_record_unit_tests.rs',
  import.meta.url,
);
const SEED_TESTS_URL = new URL(
  '../../../../../../../query/shamir-query-types/src/read/tests/receipts/seed_status_tests.rs',
  import.meta.url,
);

interface VectorRecord {
  readonly name: string;
  readonly type: string;
  readonly kind: 'accept' | 'reject';
  readonly error?: string;
  readonly hex: string;
  readonly canonicalHex?: string;
}

const vectors = JSON.parse(readFileSync(VECTORS_URL, 'utf8')) as readonly VectorRecord[];

function vectorRow(name: string): VectorRecord {
  const row = vectors.find((candidate) => candidate.name === name);
  if (row === undefined) {
    throw new Error(`vector ${name} not found in numeric_vectors.json`);
  }
  return row;
}

/** Parse every flat `vec![...]` byte-array literal of the Rust unit-test
 * source (read, never copied). */
function rustVecBlocks(source: string): readonly string[] {
  const out: string[] = [];
  for (const match of source.matchAll(/vec!\[([^\]]*)\]/g)) {
    const tokens = match[1]!.split(',').map((token) => token.trim()).filter((token) => token.length > 0);
    const bytes = tokens.map((token) => {
      // The Rust goldens spell ASCII bytes as `b'e'` literals.
      const char = token.match(/^b'(.)'$/s);
      if (char !== null) return char[1]!.codePointAt(0)!;
      return /^0x[0-9a-fA-F]{1,2}$/.test(token)
        ? Number.parseInt(token.slice(2), 16)
        : Number.NaN;
    });
    if (!bytes.every((byte) => byte >= 0 && byte <= 0xff)) continue;
    out.push(bytes.map((byte) => byte.toString(16).padStart(2, '0')).join(''));
  }
  return out;
}

/** One `vec![...]` golden by its exact hex prefix (`81 <reply-id> ...`). */
function envelopeGolden(source: string, prefix: string): string {
  const hits = rustVecBlocks(source).filter((hex) => hex.startsWith(prefix));
  if (hits.length !== 1) {
    throw new Error(`expected exactly one vec golden with prefix ${prefix}, got ${hits.length}`);
  }
  return hits[0]!;
}

/** Every `h("...")` hex literal of the seed-status test source. */
function seedHexes(source: string): readonly string[] {
  return [...source.matchAll(/h\("([0-9a-fA-F]+)"\)/g)].map((match) => match[1]!.toLowerCase());
}

function bytesOf(hex: string): Uint8Array {
  expect(hex.length % 2).toBe(0);
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i += 1) {
    out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes).map((byte) => byte.toString(16).padStart(2, '0')).join('');
}

const BUDGET = 5;

function adapterRead(bytes: Uint8Array): unknown {
  const reader = new StrictReader(bytes);
  const value = QUERY_RECORD_ADAPTER.read(reader, BUDGET);
  reader.finish();
  return value;
}

function adapterRoundTrip(bytes: Uint8Array): string {
  const reader = new StrictReader(bytes);
  const value = QUERY_RECORD_ADAPTER.read(reader, BUDGET);
  reader.finish();
  const writer = new WireWriter();
  QUERY_RECORD_ADAPTER.write(writer, value, BUDGET);
  return hexOf(writer.finish());
}

function adapterReadUnfinished(bytes: Uint8Array): unknown {
  return QUERY_RECORD_ADAPTER.read(new StrictReader(bytes), BUDGET);
}

function expectKind(hex: string, kind: string): void {
  expect(() => adapterRead(bytesOf(hex))).toThrowError(
    expect.objectContaining({ name: 'WireStrictError', kind }),
  );
}

const unitTests = readFileSync(UNIT_TESTS_URL, 'utf8');
const seedTests = readFileSync(SEED_TESTS_URL, 'utf8');

describe('typed reply families 0/1/2/4 (export receipts, changes-since)', () => {
  it('the Rust envelope goldens decode and re-encode byte for byte', () => {
    const id0 = envelopeGolden(unitTests, '81008100a165');
    const id1 = envelopeGolden(unitTests, '81018700a165');
    const id2 = envelopeGolden(unitTests, '81028100c3');
    const id4 = envelopeGolden(unitTests, '8104840007019002c00308');
    expect(adapterRoundTrip(bytesOf(id0))).toBe(id0);
    expect(adapterRoundTrip(bytesOf(id1))).toBe(id1);
    expect(adapterRoundTrip(bytesOf(id2))).toBe(id2);
    expect(adapterRoundTrip(bytesOf(id4))).toBe(id4);
    // The decoded named shapes (the golden values of the Rust test).
    expect(adapterRead(bytesOf(id0))).toEqual({ typedReply: 0, export_id: 'e' });
    expect(adapterRead(bytesOf(id1))).toEqual({
      typedReply: 1,
      export_id: 'e',
      phase: 'done',
      sections: 1,
      items: 2,
      bytes: 3,
      artifact_name: 'n',
      failure: 'io',
    });
    expect(adapterRead(bytesOf(id2))).toEqual({ typedReply: 2, cancelled: true });
    expect(adapterRead(bytesOf(id4))).toEqual({
      typedReply: 4,
      changes_since: 7,
      events: [],
      gap_at: null,
      visible_through: 8,
    });
  });

  it('the skipped status Option decodes an absent member as null and re-encodes it absent', () => {
    // The id-1 golden with members 5/6 dropped (the absent-Option shape of
    // `export_status_receipt_tests.rs` ABSENT_NUMERIC): synthesized INPUT,
    // the assertion is the decoded nulls and the re-encoded hole.
    const decoded = adapterRead(bytesOf('81018500a1650103020103020403')) as Record<string, unknown>;
    expect(decoded['artifact_name']).toBe(null);
    expect(decoded['failure']).toBe(null);
    const writer = new WireWriter();
    QUERY_RECORD_ADAPTER.write(writer, decoded, BUDGET);
    expect(hexOf(writer.finish())).toBe('81018500a1650103020103020403');
  });

  it('u64Wire: a decimal-string position decodes losslessly and re-encodes unsigned', () => {
    // `u64_wire::deserialize` accepts the decimal string of a value above
    // i64::MAX; the derived u64 serialization stays plain unsigned.
    const decoded = adapterRead(bytesOf('81048400cf8000000000000000019002c00308')) as Record<string, unknown>;
    expect(decoded['changes_since']).toBe(9223372036854775808n);
    const writer = new WireWriter();
    QUERY_RECORD_ADAPTER.write(writer, decoded, BUDGET);
    expect(hexOf(writer.finish())).toBe('81048400cf8000000000000000019002c00308');
  });

  it('strictness controls of the export and changes-since families', () => {
    // The unknown member 1 of the start receipt is skipped (lane #2618b): the
    // frame decodes to its known member and re-encodes canonically without it.
    expect(adapterRead(bytesOf('81008200a16101c0'))).toEqual({ typedReply: 0, export_id: 'a' });
    expect(adapterRoundTrip(bytesOf('81008200a16101c0'))).toBe('81008100a161');
    // Nil required value, string payload at the struct site, missing required
    // member, bad bare-enum id, and signed gap position.
    expectKind('81008100c0', 'decode');
    expectKind('8100a178c0', 'decode');
    expectKind('81018100a161', 'decode');
    expectKind('81018300a1610106', 'decode');
    expectKind('81048400070190' + '02d0ff' + '0308', 'decode');
    // The reserved id 3, the out-of-range ids, a signed reply key.
    expectKind('8103c0', 'invalid-identifier');
    expectKind('810980', 'invalid-identifier');
    expectKind('81d000c0', 'invalid-identifier');
    // A second envelope entry is multiple-entries (parsed, then raised).
    expectKind('8204840007019002c00308' + '00c0', 'multiple-entries');
    // Trailing bytes fail at finish().
    expect(() => adapterReadUnfinished(bytesOf('81008100a16161'))).not.toThrow();
    expect(() => new StrictReader(bytesOf('81008100a16161ff')).finish()).toThrowError(WireStrictError);
  });

  it('an event carries the numeric actor, the bin key, the byte-array value and the bare ChangeOpKind', () => {
    const { hex } = vectorRow('typed-reply-changes-since-events');
    const decoded = adapterRead(bytesOf(hex)) as Record<string, unknown>;
    expect(decoded['gap_at']).toBe(null);
    expect(decoded['visible_through']).toBe(15);
    const events = decoded['events'] as readonly Record<string, unknown>[];
    expect(events.map((event) => event['actor']))
      .toEqual(['System', { Admin: 42 }, { User: 18446744073709551615n }]);
    const changes = events[0]!['changes'] as readonly Record<string, unknown>[];
    expect(changes[0]).toEqual({
      table: 'users', key: new Uint8Array([1, 2]), op: 'Put', value: new Uint8Array([5, 200]),
    });
    expect(changes[1]!['op']).toBe('Delete');
    expect(changes[1]!['value']).toBe(null);
  });
});

describe('typed reply family 8 (the real replication status)', () => {
  const SEED_ACCEPT_ROWS = [
    'typed-reply-seed-status-empty-envelope',
    'typed-reply-seed-status-repository-ordinary',
    'typed-reply-seed-status-catalogue-fallback',
  ] as const;

  it('the shared accept rows decode and re-encode byte for byte', () => {
    for (const name of SEED_ACCEPT_ROWS) {
      const row = vectorRow(name);
      expect(row.kind, name).toBe('accept');
      expect(adapterRoundTrip(bytesOf(row.hex)), name).toBe(row.hex);
    }
    expect(adapterRead(bytesOf(vectorRow('typed-reply-seed-status-empty-envelope').hex))).toEqual({
      typedReply: 8,
      subscriptions: [],
    });
  });

  it('the repository row decodes to the 23 fixed members with null facts', () => {
    const decoded = adapterRead(bytesOf(vectorRow('typed-reply-seed-status-repository-ordinary').hex)) as Record<string, unknown>;
    const rows = decoded['subscriptions'] as readonly Record<string, unknown>[];
    expect(rows.length).toBe(1);
    const row = rows[0]!;
    expect(row['rowKind']).toBe('repository');
    expect(Object.keys(row).length).toBe(24); // rowKind + the 23 fixed members
    expect(row['installation_state']).toBe('ordinary');
    expect(row['status_message']).toBe(null);
    expect(row['recorded_identity']).toBe(null);
    expect(row['source_lineage_id']).toBe(null);
    expect(row['upstream_bookmark']).toBe(0);
    expect(row['next_pull_version']).toBe(1);
  });

  it('the catalogue row decodes to the named record with order preserved', () => {
    const decoded = adapterRead(bytesOf(vectorRow('typed-reply-seed-status-catalogue-fallback').hex)) as Record<string, unknown>;
    const row = (decoded['subscriptions'] as readonly Record<string, unknown>[])[0]!;
    expect(row['rowKind']).toBe('catalogue');
    expect(Object.keys(row).slice(1)).toEqual([
      'name', 'upstream', 'publication', 'profile', 'binding_version',
      'binding_generation', 'binding_destinations', 'state',
    ]);
    expect(row['binding_destinations']).toEqual([{ db: 'd', repo: 'r' }]);
    expect(row['state']).toBe('paused');
  });

  it('the Rust seed-status bytes decode and re-encode byte for byte', () => {
    const hexes = seedHexes(seedTests);
    // The repository accept pin of numeric_envelope_and_row_bytes_are_pinned.
    const ordinary = hexes.find((hex) => hex.startsWith('81088100918100de0017'))!;
    expect(adapterRoundTrip(bytesOf(ordinary))).toBe(ordinary);
    // The catalogue-fallback row is pinned ONLY by the shared vector (the
    // Rust file carries no such h() literal).
    const fallback = vectorRow('typed-reply-seed-status-catalogue-fallback').hex;
    expect(adapterRoundTrip(bytesOf(fallback))).toBe(fallback);
  });

  it('the shared reject rows keep their classes through the QueryRecord carrier', () => {
    expectKind(vectorRow('typed-reply-seed-status-reserved-id-3').hex, 'invalid-identifier');
    expectKind(vectorRow('typed-reply-seed-status-signed-key').hex, 'invalid-identifier');
    expectKind(vectorRow('typed-reply-seed-status-multiple-entries').hex, 'multiple-entries');
    expectKind(vectorRow('typed-reply-seed-status-trailing-bytes').hex, 'decode');
    expectKind(vectorRow('typed-reply-seed-status-bad-row-tag').hex, 'invalid-identifier');
    // The string reply key IS refused by the carrier too
    // (`carrier_refuses_string_signed_and_multiple_keys_and_trailing_bytes`,
    // seed_status_tests.rs:610): the Direct `QueryValue` map denies the
    // integer map key inside the payload — the `decode` class.
    expectKind(vectorRow('typed-reply-seed-status-string-key').hex, 'decode');
  });

  it('the Rust refuse frames keep their classes', () => {
    const hexes = seedHexes(seedTests);
    // carrier_refuses_reserved_id_3_and_wrong_ids / ..._string_signed_...
    // / ..._bad_row_variant_and_bad_lineage_width / ..._unmodelled_catalogue.
    const id9 = hexes.find((hex) => hex === '8109810090');
    const badRowTag = hexes.find((hex) => hex === '8108810091810280');
    const emptyRow = hexes.find((hex) => hex === '81088100918100800e');
    const lineage15 = hexes.find((hex) => hex === '8108810091810081118f000000000000000000000000000000');
    const catalogue14 = hexes.find((hex) => hex === '81088100918101810ea178');
    expect(id9).toBeDefined();
    expect(badRowTag).toBeDefined();
    expectKind(id9!, 'invalid-identifier');
    expectKind(badRowTag!, 'invalid-identifier');
    expectKind(emptyRow!, 'decode');
    expectKind(lineage15!, 'decode');
    expectKind(catalogue14!, 'decode');
  });
});

describe('replies as the Rust serializer writes them', () => {
  const rows = (vectors as readonly (VectorRecord & { readonly type: string })[])
    .filter((row) => row.kind === 'accept' && (row.type === 'TypedReplyDto' || row.type === 'QueryRecord'));
  const decoded = (name: string) => adapterRead(bytesOf(vectorRow(name).hex)) as Record<string, any>;

  it('every committed reply row decodes and re-encodes byte for byte', () => {
    const failures = rows.flatMap((row) => {
      try {
        const actual = adapterRoundTrip(bytesOf(row.hex));
        return actual === (row.canonicalHex ?? row.hex) ? [] : [`${row.name}: ${actual}`];
      } catch (error) {
        return [`${row.name}: ${String(error)}`];
      }
    });
    expect(failures).toEqual([]);
  });

  it('every committed root reply row decodes through the typed response codec', () => {
    const roots = (vectors as readonly (VectorRecord & { readonly type: string; readonly nilForm?: boolean })[])
      .filter((row) => row.kind === 'accept' && row.type === 'DbResponse' && row.nilForm !== true);
    const failures = roots.flatMap((row) => {
      try {
        const actual = hexOf(encodeDbResponse(decodeDbResponse(bytesOf(row.hex))));
        // A lane #2618 row carries an unknown member the reply codec SKIPS,
        // so the canonical re-encode drops it — the same rule the root
        // slice test pins with `canonicalHex`.
        return actual === (row.canonicalHex ?? row.hex) ? [] : [`${row.name}: ${actual}`];
      } catch (error) {
        return [`${row.name}: ${String(error)}`];
      }
    });
    expect(failures).toEqual([]);
  });

  it('the schema receipt is `{0: operation tag, 1: payload}`', () => {
    expect(decoded('typed-reply-schema-get-receipt'))
      .toEqual({ typedReply: 18, schemaTag: 55, table: 't', repo: 'r', schema: [], schema_version: 1 });
    expect(decoded('typed-reply-schema-remove-receipt'))
      .toMatchObject({ schemaTag: 54, table: 'users', ok: true, schema_version: 4, removed: true });
  });

  it('migration plan codes and the in-doubt fault decode to names and the fault', () => {
    const plan = decoded('typed-reply-migration-plan-operations');
    expect(plan['operations'].map((op: any) => op.operation_kind)).toEqual(['create_table', 'set_table_schema']);
    expect(plan['recovery_summary']).toEqual(['resume_under_new_fence', 'review_declared_dependencies']);
    expect(decoded('typed-reply-migration-status-in-doubt')['in_flight'].in_doubt_reason).toEqual({ code: 61 });
  });

  it('DESCRIBE TABLE carries retention and buffer values and omits absent members', () => {
    const full = decoded('typed-reply-describe-table-full');
    expect(full['retention']).toEqual({ max_count: 100n });
    expect(full['buffer']).toEqual({
      max_bytes: 1048576n, max_entries: 500n,
    });
    expect(full).toMatchObject({ owner: 'alice', group: 'staff', mode: 448 });
    expect(Object.keys(decoded('typed-reply-describe-table-receipt'))).not.toContain('retention');
  });

  it('a row value is a DVal root whatever the slice budget', () => {
    // A nested sub-batch reply is decoded with the request budget.
    const rows = [
      { rowKind: 'result', value: ['missing'] },
      { rowKind: 'projection', values: { entries: [{ key: 0, value: 7 }] } },
    ];
    for (const row of rows) {
      const writer = new WireWriter();
      QUERY_RECORD_ADAPTER.write(writer, row, REQUEST_DEPTH_BUDGET);
      const reader = new StrictReader(writer.finish());
      expect(QUERY_RECORD_ADAPTER.read(reader, REQUEST_DEPTH_BUDGET)).toEqual(row);
    }
  });

  it('a row id may hold "i" and "o", and a negative integer is a number', () => {
    const row = decoded('queryrecord-full-row-id-with-i-and-o');
    expect(row['id']).toBe('8C2kCzsB2fJy9MiZos1mS');
    expect(row['value'].entries[0]).toEqual({ key: 1n, value: -5 });
  });
});

// ── lane #2618(b): a client skips unknown success-reply members ─────────────
//
// Per major typed-reply family: (a) an unknown member id carrying a nested
// map/array is skipped, (b) the known members decode to their values, (c) a
// duplicate of the UNKNOWN id is refused, and (d) a frame whose unknown
// value nests exactly one level past the UNIFIED budget throws the
// decode-class depth error while the same frame at the bound decodes.
// All frames are built programmatically.

/** nestedArrays(k) writes k + 1 containers. The envelope and payload maps
 * own levels 1–2; SKIP_BUDGET + 1 goes one level past the bound. */
const SKIP_BUDGET = MAX_SKIP_DEPTH - 3;

function unsigned(value: number | bigint) {
  return (writer: WireWriter): void => {
    writer.writeUnsigned(value);
  };
}

function text(value: string) {
  return (writer: WireWriter): void => {
    writer.writeStr(value);
  };
}

/** `'91' * k + '90'` — k nested one-element arrays over an empty array,
 * written with the writer, never a literal. */
function nestedArrays(k: number) {
  return (writer: WireWriter): void => {
    const build = (remaining: number): void => {
      if (remaining === 0) {
        writer.writeArrayHeader(0);
        return;
      }
      writer.writeArrayHeader(1);
      build(remaining - 1);
    };
    build(k);
  };
}

/** A zeroed `[u8; 32]` checksum value. */
function zeroChecksum(writer: WireWriter): void {
  writer.writeArrayHeader(32);
  for (let i = 0; i < 32; i += 1) writer.writeUnsigned(0);
}

/** `{replyId: {…members}}` with the entries written in the given order. */
function typedFrame(
  id: number,
  entries: readonly (readonly [number, (writer: WireWriter) => void])[],
): Uint8Array {
  const writer = new WireWriter();
  writer.writeMapHeader(1);
  writer.writeUnsigned(id);
  writer.writeMapHeader(entries.length);
  for (const [key, value] of entries) {
    writer.writeUnsigned(key);
    value(writer);
  }
  return writer.finish();
}

function expectDepthBound(
  canonicalAtBound: Uint8Array,
  frameAtBound: Uint8Array,
  frameTooDeep: Uint8Array,
  expectedDecoded: unknown,
): void {
  expect(adapterRead(frameAtBound)).toEqual(expectedDecoded);
  expect(hexOf(canonicalAtBound)).toBe(adapterRoundTrip(frameAtBound));
  expect(() => adapterRead(frameTooDeep)).toThrowError(
    expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }),
  );
}

describe('unknown-member tolerance per typed-reply family (lane #2618b)', () => {
  it('export receipts (ids 0/1/2): unknown member skipped, duplicate refused, depth counted', () => {
    // (a)+(b): the status receipt {0:'e',1:done,2:1,3:2,4:3} plus the
    // unknown member 9 with a nested map/array value.
    const atBound = typedFrame(1, [
      [0, text('e')], [1, unsigned(3)], [2, unsigned(1)], [3, unsigned(2)], [4, unsigned(3)],
      [9, nestedArrays(SKIP_BUDGET)],
    ]);
    const canonical = typedFrame(1, [
      [0, text('e')], [1, unsigned(3)], [2, unsigned(1)], [3, unsigned(2)], [4, unsigned(3)],
    ]);
    expect(adapterRead(atBound)).toEqual({
      typedReply: 1, export_id: 'e', phase: 'done', sections: 1, items: 2, bytes: 3,
      artifact_name: null, failure: null,
    });
    expect(adapterRoundTrip(atBound)).toBe(hexOf(canonical));
    // (c): duplicate of the UNKNOWN id 9 (different widths) is the decode class.
    const duplicated = typedFrame(1, [
      [0, text('e')], [1, unsigned(3)], [2, unsigned(1)], [3, unsigned(2)], [4, unsigned(3)],
      [9, unsigned(0)], [9, unsigned(0)],
    ]);
    expect(() => adapterRead(duplicated)).toThrowError(
      expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }),
    );
    // (d): one level past the unified budget throws, at the bound decodes.
    expectDepthBound(
      canonical,
      atBound,
      typedFrame(1, [
        [0, text('e')], [1, unsigned(3)], [2, unsigned(1)], [3, unsigned(2)], [4, unsigned(3)],
        [9, nestedArrays(SKIP_BUDGET + 1)],
      ]),
      {
        typedReply: 1, export_id: 'e', phase: 'done', sections: 1, items: 2, bytes: 3,
        artifact_name: null, failure: null,
      },
    );
  });

  it('changes-since (id 4): unknown member skipped, duplicate refused, depth counted', () => {
    const known: readonly (readonly [number, (writer: WireWriter) => void])[] = [
      [0, unsigned(7)], [1, (writer) => writer.writeArrayHeader(0)], [3, unsigned(8)],
    ];
    const expected = { typedReply: 4, changes_since: 7, events: [], gap_at: null, visible_through: 8 };
    const atBound = typedFrame(4, [...known, [9, nestedArrays(SKIP_BUDGET)]]);
    // `gap_at` is a plain `Option` (present-nil `c0`), so the canonical
    // re-encode writes it even though the input omitted it. Optional identity
    // fields stay absent on legacy-shaped replies.
    const canonical = typedFrame(4, [
      [0, unsigned(7)], [1, (writer) => writer.writeArrayHeader(0)],
      [2, (writer) => writer.writeNil()], [3, unsigned(8)],
    ]);
    expect(adapterRead(atBound)).toEqual(expected);
    expect(adapterRead(atBound)).not.toHaveProperty('lineage_id');
    expect(adapterRead(atBound)).not.toHaveProperty('history_epoch');
    expect(adapterRoundTrip(atBound)).toBe(hexOf(canonical));

    const lineageOnlyFrame = typedFrame(4, [
      [0, unsigned(7)], [1, (writer) => writer.writeArrayHeader(0)],
      [2, (writer) => writer.writeNil()], [3, unsigned(8)],
      [4, (writer) => writer.writeStr('00112233445566778899aabbccddeeff')],
    ]);
    expect(adapterRead(lineageOnlyFrame)).toEqual({
      typedReply: 4, changes_since: 7, events: [], gap_at: null, visible_through: 8,
      lineage_id: '00112233445566778899aabbccddeeff',
    });

    const epochOnlyFrame = typedFrame(4, [
      [0, unsigned(7)], [1, (writer) => writer.writeArrayHeader(0)],
      [2, (writer) => writer.writeNil()], [3, unsigned(8)],
      [5, unsigned(9)],
    ]);
    expect(adapterRead(epochOnlyFrame)).toEqual({
      typedReply: 4, changes_since: 7, events: [], gap_at: null, visible_through: 8,
      history_epoch: 9n,
    });

    const identityFrame = typedFrame(4, [
      [0, unsigned(7)], [1, (writer) => writer.writeArrayHeader(0)],
      [2, (writer) => writer.writeNil()], [3, unsigned(8)],
      [4, (writer) => writer.writeStr('00112233445566778899aabbccddeeff')],
      [5, unsigned(0xffff_ffff_ffff_ffffn)],
    ]);
    expect(adapterRead(identityFrame)).toEqual({
      typedReply: 4, changes_since: 7, events: [], gap_at: null, visible_through: 8,
      lineage_id: '00112233445566778899aabbccddeeff', history_epoch: 0xffff_ffff_ffff_ffffn,
    });
    expect(adapterRoundTrip(identityFrame)).toBe(hexOf(identityFrame));

    const duplicated = typedFrame(4, [...known, [9, unsigned(0)], [9, unsigned(0)]]);
    expect(() => adapterRead(duplicated)).toThrowError(
      expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }),
    );
    expectDepthBound(
      canonical,
      atBound,
      typedFrame(4, [...known, [9, nestedArrays(SKIP_BUDGET + 1)]]),
      expected,
    );
  });

  it('seed status (id 8): unknown member skipped, duplicate refused, depth counted', () => {
    const known: readonly (readonly [number, (writer: WireWriter) => void])[] = [
      [0, (writer) => writer.writeArrayHeader(0)],
    ];
    const expected = { typedReply: 8, subscriptions: [] };
    // The seed-status top-level loop skips at the same unified budget as
    // every other family (envelope + payload map + rows array charged).
    const atBound = typedFrame(8, [...known, [9, nestedArrays(SKIP_BUDGET)]]);
    const canonical = typedFrame(8, known);
    expect(adapterRead(atBound)).toEqual(expected);
    expect(adapterRoundTrip(atBound)).toBe(hexOf(canonical));
    const duplicated = typedFrame(8, [...known, [9, unsigned(0)], [9, unsigned(0)]]);
    expect(() => adapterRead(duplicated)).toThrowError(
      expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }),
    );
    expectDepthBound(
      canonical,
      atBound,
      typedFrame(8, [...known, [9, nestedArrays(SKIP_BUDGET + 1)]]),
      expected,
    );
  });

  it('migration apply (id 5) and schema receipt (id 18): unknown members skipped, duplicates refused', () => {
    const applyKnown: readonly (readonly [number, (writer: WireWriter) => void])[] = [
      [0, unsigned(1)], [1, text('m')], [2, unsigned(1)], [3, zeroChecksum], [4, text('done')],
    ];
    const applyExpected = {
      typedReply: 5, protocol_version: 1, migration_id: 'm', ordinal: 1,
      checksum: new Uint8Array(32), status: 'done', applied_at_unix_micros: null,
      fence_generation: null, error: null,
    };
    const applyAtBound = typedFrame(5, [...applyKnown, [9, nestedArrays(SKIP_BUDGET)]]);
    const applyCanonical = typedFrame(5, applyKnown);
    expect(adapterRead(applyAtBound)).toEqual(applyExpected);
    expect(adapterRoundTrip(applyAtBound)).toBe(hexOf(applyCanonical));
    const applyDuplicated = typedFrame(5, [...applyKnown, [9, unsigned(0)], [9, unsigned(0)]]);
    expect(() => adapterRead(applyDuplicated)).toThrowError(
      expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }),
    );
    expectDepthBound(
      applyCanonical,
      applyAtBound,
      typedFrame(5, [...applyKnown, [9, nestedArrays(SKIP_BUDGET + 1)]]),
      applyExpected,
    );
    // The schema receipt `{0: tag, 1: payload}` skips an unknown member id
    // anywhere in the loop (the schema-tag order stays strict).
    const schemaKnown: readonly (readonly [number, (writer: WireWriter) => void])[] = [
      [0, unsigned(55)],
      [1, (writer) => {
        writer.writeMapHeader(4);
        writer.writeUnsigned(0); writer.writeStr('t');
        writer.writeUnsigned(1); writer.writeStr('r');
        writer.writeUnsigned(2); writer.writeArrayHeader(0);
        writer.writeUnsigned(3); writer.writeUnsigned(1);
      }],
    ];
    const schemaExpected = { typedReply: 18, schemaTag: 55, table: 't', repo: 'r', schema: [], schema_version: 1 };
    const schemaAtBound = typedFrame(18, [...schemaKnown, [9, nestedArrays(SKIP_BUDGET)]]);
    const schemaCanonical = typedFrame(18, schemaKnown);
    expect(adapterRead(schemaAtBound)).toEqual(schemaExpected);
    expect(adapterRoundTrip(schemaAtBound)).toBe(hexOf(schemaCanonical));
    const schemaDuplicated = typedFrame(18, [...schemaKnown, [9, unsigned(0)], [9, unsigned(0)]]);
    expect(() => adapterRead(schemaDuplicated)).toThrowError(
      expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }),
    );
    expectDepthBound(
      schemaCanonical,
      schemaAtBound,
      typedFrame(18, [...schemaKnown, [9, nestedArrays(SKIP_BUDGET + 1)]]),
      schemaExpected,
    );
  });

  it('describe table (id 25): unknown member with a nested vec/map value skips and re-encodes canonically', () => {
    const known: readonly (readonly [number, (writer: WireWriter) => void])[] = [
      [0, text('t')], [1, text('r')],
      [2, (writer) => writer.writeArrayHeader(0)],
      [3, unsigned(1)],
      [4, (writer) => writer.writeArrayHeader(0)],
      [5, (writer) => writer.writeArrayHeader(0)],
    ];
    const expected = {
      typedReply: 25, table: 't', repo: 'r', schema: [], schema_version: 1,
      indexes: [], validators: [],
    };
    const atBound = typedFrame(25, [...known, [12, nestedArrays(SKIP_BUDGET)]]);
    const canonical = typedFrame(25, known);
    expect(adapterRead(atBound)).toEqual(expected);
    expect(adapterRoundTrip(atBound)).toBe(hexOf(canonical));
    expect(() => adapterRead(typedFrame(25, [...known, [12, unsigned(0)], [12, unsigned(0)]])))
      .toThrowError(expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }));
    expectDepthBound(
      canonical,
      atBound,
      typedFrame(25, [...known, [12, nestedArrays(SKIP_BUDGET + 1)]]),
      expected,
    );
  });
});

// ── lane #2618: the shared NESTED duplicate rows ride these readers ────────
//
// The plain accept rows are already consumed by the existing families tests
// above; this sweep pins the `-nested-duplicate-member` REJECT twins: a
// repeated member id INSIDE a nested reply struct (`FieldRuleDto`,
// `ResourceRef`, `Retention`, ... ) is the `decode` class.

const NESTED_DUPLICATE_REJECTS = vectors.filter(
  (row) => row.type === 'TypedReplyDto' && row.kind === 'reject' &&
    row.name.startsWith('typed-reply-') && row.name.endsWith('-nested-duplicate-member'),
);

describe('the shared nested duplicate-member vector rows (lane #2618)', () => {
  it('every nested duplicate-member reject row throws the decode class', () => {
    expect(NESTED_DUPLICATE_REJECTS.length).toBeGreaterThanOrEqual(10);
    for (const row of NESTED_DUPLICATE_REJECTS) {
      expectKind(row.hex, 'decode');
    }
  });
});
