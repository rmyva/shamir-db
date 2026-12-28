/**
 * Round C4k (task #2030, prompt 277) controls: the adapter wiring of the
 * round, with every class cited to its converted Rust oracle.
 *
 * - `FieldRuleDto`: the flat 21-field wire form (`FieldRuleWire`
 *   declaration order), `deny_unknown_fields` on the decode (`decode`
 *   class; oracle `converted/ddl_side/field_rule_tests.rs`
 *   `field_rule_numeric_simple_oracles_round_trips` lines 290-353 and
 *   `field_rule_numeric_full_round_trip_and_absence` lines 357-446) and the
 *   REQUIRED members `path` and `type` (schema_ops.rs lines 71-73: a map
 *   missing either id is serde `missing_field`, the `decode` class);
 * - `Select` is ADMITTED (owner budget decision: the derived
 *   `SLICE_DEPTH_BUDGET` moved 4 -> 5); the depth-boundary controls below
 *   pin accept-at-limit / refuse-one-past for the recursive `Filter`, the
 *   recursive `SelectExpr`, the new Select path and the OLD generic
 *   `readValue` path at its own `MAX_SKIP_DEPTH` boundary;
 * - C4k REMAINDER (oracle branch `wire-dict-4-oracle-c4k2b`, f1ec38025):
 *   `ReadQuery`, `QueryResult`, `AddSchemaRuleOp`, `CreateTableOp`,
 *   `SetTableSchemaOp`, the `Temporal` ext enum and the three cursor roots
 *   `create_cursor`/`cursor_page`/`record` are ADMITTED — every one of
 *   their full reached shapes is pinned by exact byte literals there
 *   (read_query_tests.rs 21-432: smallest 15 B / nested 58 B / full 162 B
 *   NUMERIC + 432 B NAMED; query_result_tests.rs 44-279: empty 3 B / rows
 *   6 B / full 128 B NUMERIC + 478 B NAMED; the three DDL-op oracles;
 *   cursor_roots_tests.rs 39-247). The derived budget moves 5 -> 6: the
 *   generated-graph longest path is now ReadQuery -> Select -> SelectItem
 *   -> SelectExpr -> SelectExprValue (5 slice-graph levels + 1 root-payload
 *   level), still DERIVED, never copied from the Rust library default.
 *   Named EXCLUSIONS (enumerated in the test bodies below): the Rust NAMED
 *   `QueryResult`'s named exclusions include both the QueryValue Big/Dec/Set
 *   value slots and the QueryRecord Direct(Big/Dec/Set) record slots, all of
 *   which have no sourced golden literal. The ops' positional-struct and
 *   named deny-unknown reject classes remain Rust-decoder-only.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { MAX_SKIP_DEPTH, SLICE_DEPTH_BUDGET, StrictReader } from '../../../primitives/reader.js';
import { SLICE_STRUCTS, SLICE_EXT_ENUMS } from '../../../ids/generated/nested.gen.js';
import { DB_REQUEST_IDS, DB_REQUEST_PAYLOAD_FIELDS } from '../../../ids/generated/ids.gen.js';
import type { RootStructField } from '../../../root/common.js';
import { WireWriter } from '../../../primitives/writer.js';
import { QUERY_RECORD_ADAPTER } from '../../../adapters/impl/c4k/query-record.js';
import { decodeDbRequest, decodeDbResponse, encodeDbRequest, encodeDbResponse } from '../../../root/index.js';
import { readSliceValue, sliceDepthBudget, writeSliceValue } from '../../../root/nested.js';
import { WireStrictError } from '../../../primitives/errors.js';
import { C4K_NESTED_ACCEPT_VECTORS } from './c4k-standalone-vectors.js';

interface RootVariant {
  readonly id: number;
  readonly unit: boolean;
  readonly rust: string;
}
const REQUEST_IDS = DB_REQUEST_IDS as unknown as Readonly<Record<string, RootVariant>>;
const REQUEST_FIELDS = DB_REQUEST_PAYLOAD_FIELDS as unknown as Readonly<Record<string, readonly RootStructField[]>>;

/** Frame helpers, structurally identical to `root/__tests__/root-skip-depth.test.ts`. */
function bytes(...parts: readonly (readonly number[] | Uint8Array)[]): Uint8Array {
  const length = parts.reduce((sum, part) => sum + part.length, 0);
  const out = new Uint8Array(length);
  let offset = 0;
  for (const part of parts) {
    out.set(part, offset);
    offset += part.length;
  }
  return out;
}

function rootPayload(variantId: number, payload: Uint8Array): Uint8Array {
  return bytes([0x81, variantId], payload);
}

function payloadMap(...entries: readonly (readonly [number, Uint8Array])[]): Uint8Array {
  const body: number[][] = [[0x80 | entries.length]];
  for (const [key, value] of entries) body.push([key], Array.from(value));
  return bytes(...body);
}

function assertDepthError(run: () => unknown, what: string, slice = false): void {
  try {
    run();
    expect.unreachable('over-budget nesting must be rejected');
  } catch (error) {
    expect(error).toBeInstanceOf(WireStrictError);
    expect(error).toMatchObject({
      name: 'WireStrictError',
      kind: 'decode',
      message: `${what}: nested ${slice ? 'slice ' : ''}depth budget exceeded`,
    });
    expect(error).not.toBeInstanceOf(RangeError);
  }
}

interface VectorRecord {
  readonly name: string;
  readonly family: string;
  readonly type: string;
  readonly kind: 'accept' | 'reject';
  readonly hex: string;
  /** Canonical re-encode of a lane #2618(b) flipped accept row whose `hex`
   * still carries the unknown member the adapter skips; absent when the row
   * is already canonical. */
  readonly canonicalHex?: string;
  readonly error?: string;
}

const vectors = JSON.parse(readFileSync(new URL(
  '../../../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
), 'utf8')) as readonly VectorRecord[];

const C4K_NESTED_PINNED_NAMES = [
  'field-rule-full-numeric',
  'select-all', 'select-field-alias-distinct', 'select-expr-field',
  'temporal-latest', 'at-timestamp-zero', 'at-version-zero',
  'readquery-smallest', 'readquery-nested-cond', 'readquery-full', 'temporal-as-of',
  'queryresult-empty', 'queryresult-rows', 'queryresult-full', 'queryresult-reflective-key',
  'add-schema-rule-full',
  'create-table-minimal', 'create-table-full', 'set-table-schema-minimal', 'set-table-schema-full',
] as const;
const FIELD_RULE_INCLUDED_NAMES = ['field-rule-full-numeric'] as const;
const FIELD_RULE_EXCLUDED_NAMES = [
  'select-all', 'select-field-alias-distinct', 'select-expr-field', 'temporal-latest', 'at-timestamp-zero', 'at-version-zero',
  'readquery-smallest', 'readquery-nested-cond', 'readquery-full', 'temporal-as-of',
  'queryresult-empty', 'queryresult-rows', 'queryresult-full', 'queryresult-reflective-key',
  'add-schema-rule-full', 'create-table-minimal', 'create-table-full',
  'set-table-schema-minimal', 'set-table-schema-full',
] as const;
const SELECT_EXPR_PINNED_NAMES = ['select-expr-field'] as const;
const TEMPORAL_PINNED_NAMES = ['temporal-latest', 'temporal-as-of'] as const;
const TEMPORAL_UNPINNED_FORMS = ['Temporal::History'] as const;
const AT_PINNED_NAMES = ['at-timestamp-zero', 'at-version-zero', 'at-version-u64-max'] as const;
const AT_UNPINNED_FORMS: readonly string[] = [];
// The numeric-fk merge retired the bare Direct/Inserted/IdBytes numeric row
// forms: the shared JSON now pins them as `reject` rows and the accepts are
// the typed replies plus the numeric row tags 22/23/24
// (`query_record.rs` visit_map: `22..=24 => numeric_record`).
const QUERY_RECORD_PINNED_NAMES = ['queryrecord-full-map-absent-id', 'queryrecord-full-map-present-id',
  'queryrecord-full-row-id-with-i-and-o',
  'queryrecord-projection-absent-slot', 'queryrecord-projection-present-nil',
  'queryrecord-projection-present-id', 'queryrecord-projection-nested-reflective-key',
  'queryrecord-result-scalar-absent-id', 'queryrecord-result-scalar-present-id',
  'queryrecord-result-nested-reflective-key', 'queryrecord-result-binary-scalar',
] as const;
// The wn8 typed reply vectors plus the lane #2618(b) flipped
// `queryrecord-reject-*-unknown-member` rows (canonical re-encode drops the
// skipped unknown member): adapter-controlled in vectors.test (the
// QueryRecord adapter's typed reply readers and numeric row readers) — NOT
// standalone table rows, but part of the exact QueryRecord inventory below.
const QUERY_RECORD_ADAPTER_CONTROL_NAMES = [
  'queryrecord-typed-apply-result', 'queryrecord-typed-plan-result', 'queryrecord-typed-status-result',
  'typed-reply-status-error',
  'queryrecord-reject-full-unknown-member',
  'queryrecord-reject-projection-unknown-member',
  'queryrecord-reject-result-unknown-member',
] as const;
const QUERY_RECORD_UNPINNED_FORMS = [
  'QueryRecord::Direct(Big)', 'QueryRecord::Direct(Dec)', 'QueryRecord::Direct(Set)',
] as const;
const QUERY_RESULT_UNPINNED_FORMS = [
  'QueryResult.value: QueryValue::Big', 'QueryResult.value: QueryValue::Dec', 'QueryResult.value: QueryValue::Set',
  'QueryResult.records: QueryRecord::Direct(Big)', 'QueryResult.records: QueryRecord::Direct(Dec)', 'QueryResult.records: QueryRecord::Direct(Set)',
] as const;
const QUERY_RECORD_REJECT_NAMES = ['queryrecord-direct-int-seven', 'queryrecord-direct-null', 'queryrecord-direct-str-x',
  'queryrecord-direct-f64-two', 'queryrecord-direct-list-null', 'queryrecord-direct-map-a-one',
  'queryrecord-inserted-map-b-seven', 'queryrecord-inserted-id-map-b-seven', 'queryrecord-bin-idbytes',
  'queryrecord-reject-nan', 'queryrecord-reject-infinity', 'queryrecord-reject-negative-infinity',
  'queryrecord-reject-reserved-id-3', 'queryrecord-reject-unknown-id-8',
  'queryrecord-reject-typed-plan-empty-map', 'queryrecord-reject-full-duplicate-member',
  'queryrecord-reject-full-named-slot',
  'queryrecord-reject-projection-duplicate-member',
  'queryrecord-reject-result-duplicate-member',
  'queryrecord-reject-result-trailing', 'queryrecord-reject-tag24-binary-map-row',
  'queryrecord-reject-tag22-raw-bin-value', 'queryrecord-reject-tag23-bin-value',
  'queryrecord-reject-named-tag22', 'queryrecord-reject-named-tag23', 'queryrecord-reject-named-tag24',
  'queryrecord-reject-raw-outer-bin', 'queryrecord-reject-direct-trailing',
  'queryrecord-reject-duplicate-outer-entry', 'queryrecord-reject-full-bin-trailing',
  'queryrecord-reject-full-bin-non-map', 'queryrecord-reject-result-map',
  'queryrecord-reject-projection-scalar',
] as const;
const QUERY_RECORD_REJECT_HEX: Readonly<Record<(typeof QUERY_RECORD_REJECT_NAMES)[number], string>> = {
  'queryrecord-reject-nan': 'cb7ff8000000000000',
  'queryrecord-reject-infinity': 'cb7ff0000000000000',
  'queryrecord-reject-negative-infinity': 'cbfff0000000000000',
  'queryrecord-reject-reserved-id-3': '8103c0',
  'queryrecord-reject-unknown-id-8': '8108c0',
  'queryrecord-reject-typed-plan-empty-map': '810680',
  'queryrecord-direct-int-seven': '07',
  'queryrecord-direct-null': 'c0',
  'queryrecord-direct-str-x': 'a178',
  'queryrecord-direct-f64-two': 'cb4000000000000000',
  'queryrecord-direct-list-null': '91c0',
  'queryrecord-direct-map-a-one': '81a16101',
  'queryrecord-inserted-map-b-seven': '81a16207',
  'queryrecord-inserted-id-map-b-seven': '82a35f6964b031313131313131313131313131313131a16207',
  'queryrecord-bin-idbytes': 'c4020102',
  'queryrecord-reject-full-duplicate-member': '81168200c40581c401010100c40581c4010101',
  'queryrecord-reject-full-named-slot': '81168100c40481a17801',
  'queryrecord-reject-projection-duplicate-member': '81178200800080',
  'queryrecord-reject-result-duplicate-member': '81188200070008',
  'queryrecord-reject-result-trailing': '811881000707',
  'queryrecord-reject-tag24-binary-map-row': '8118810081c4010101',
  'queryrecord-reject-tag22-raw-bin-value': '81168100c4020102',
  'queryrecord-reject-tag23-bin-value': '81178100c4020102',
  'queryrecord-reject-named-tag22': '81a232328100c40581c4010101',
  'queryrecord-reject-named-tag23': '81a23233810080',
  'queryrecord-reject-named-tag24': '81a23234810007',
  'queryrecord-reject-raw-outer-bin': 'c40100',
  'queryrecord-reject-direct-trailing': '0707',
  'queryrecord-reject-duplicate-outer-entry': '82168100c40581c4010101168100c40581c4010101',
  'queryrecord-reject-full-bin-trailing': '81168100c40681c4010101c0',
  'queryrecord-reject-full-bin-non-map': '81168100c40101',
  'queryrecord-reject-result-map': '81188100810007',
  'queryrecord-reject-projection-scalar': '8117810007',
};

const DEPTH = sliceDepthBudget();
const SLICE_STRUCT_TABLES = SLICE_STRUCTS as unknown as Readonly<Record<string, { readonly fields: readonly RootStructField[] }>>;
const SLICE_EXT_ENUM_TABLES = SLICE_EXT_ENUMS as unknown as Readonly<Record<string, { readonly variants: readonly { readonly fields: readonly RootStructField[] }[] }>>;

function bytesOfHex(hex: string): Uint8Array {
  return new Uint8Array((hex.match(/../g) ?? []).map((byte) => Number.parseInt(byte, 16)));
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes).map((byte) => byte.toString(16).padStart(2, '0')).join('');
}

function read(hex: string, type: string): unknown {
  const reader = new StrictReader(bytesOfHex(hex));
  const value = readSliceValue(reader, type, DEPTH);
  reader.finish();
  return value;
}

function write(type: string, value: unknown): string {
  const writer = new WireWriter();
  writeSliceValue(writer, type, value, DEPTH);
  return hexOf(writer.finish());
}


describe('round C4k: the FieldRuleDto adapter', () => {
  it('pins exact FieldRuleDto, QueryRecord and the shared C4k inventory', () => {
    const fieldRows = C4K_NESTED_ACCEPT_VECTORS.filter((row) => row.type === 'FieldRuleDto');
    const vectorNames = vectors.filter((vector) => C4K_NESTED_PINNED_NAMES.includes(vector.name as (typeof C4K_NESTED_PINNED_NAMES)[number])).map((vector) => vector.name);
    expect([...FIELD_RULE_INCLUDED_NAMES].sort()).toEqual(fieldRows.map((row) => row.name).sort());
    expect([...FIELD_RULE_INCLUDED_NAMES, ...FIELD_RULE_EXCLUDED_NAMES].sort()).toEqual([...C4K_NESTED_PINNED_NAMES].sort());
    expect([...C4K_NESTED_PINNED_NAMES].sort()).toEqual([...vectorNames].sort());
    const queryRecordRows = C4K_NESTED_ACCEPT_VECTORS.filter((row) => row.type === 'QueryRecord');
    // The retired bare-row forms are gone from the standalone table: the
    // shared JSON classifies them as rejects and all QueryRecord accepts are
    // handled through the QueryRecord adapter (vectors.test lanes).
    expect(queryRecordRows).toEqual([]);
    expect([...QUERY_RECORD_PINNED_NAMES, ...QUERY_RECORD_ADAPTER_CONTROL_NAMES, ...QUERY_RECORD_REJECT_NAMES].sort()).toEqual([
      ...vectors.filter((vector) => vector.type === 'QueryRecord').map((vector) => vector.name),
    ].sort());
    expect(QUERY_RECORD_UNPINNED_FORMS).toEqual([
      'QueryRecord::Direct(Big)', 'QueryRecord::Direct(Dec)', 'QueryRecord::Direct(Set)',
    ]);
  });

  it('the full named FieldRuleDto inclusion/exclusion inventory is exact', () => {
    const actualNames = C4K_NESTED_ACCEPT_VECTORS.map((row) => row.name);
    expect([...FIELD_RULE_INCLUDED_NAMES].sort()).toEqual(['field-rule-full-numeric']);
    expect([...FIELD_RULE_INCLUDED_NAMES, ...FIELD_RULE_EXCLUDED_NAMES].sort()).toEqual([...actualNames].sort());
    expect([...C4K_NESTED_PINNED_NAMES].sort()).toEqual([...actualNames].sort());
  });
  it('an unknown member id is the decode class (deny_unknown_fields, FieldRuleWire)', () => {
    expect(() => read('830091a16101a3696e7415c0', 'FieldRuleDto')).toThrowError(
      expect.objectContaining({ kind: 'decode' }),
    );
  });

  it('the registered dispatch inherits the reply scope: the same unknown-member bytes decode in a reply, refuse strictly', () => {
    // Rust grammar (`schema_ops.rs` `FieldRuleWire`, line 67
    // `#[serde(deny_unknown_fields)]`): the strict decode refuses an unknown
    // member id; the typed receipts 18/25 reply scope (lane #2618) skips it.
    // The registered adapter must INHERIT that scope through the ordinary
    // `readSliceValue` dispatch (no `readFieldRuleReply` special case):
    // `{0: [1], 1: "int", 21: nil}` — unknown member id 21 (0x15).
    const hex = '8300910101a3696e7415c0';
    // REPLY scope: the registered adapter skips member 21 and decodes the
    // named form (absent options `null`, absent flags `false`).
    expect(new StrictReader(bytesOfHex(hex)).inReplyScope((r) => readSliceValue(r, 'FieldRuleDto', DEPTH))).toEqual({
      path: [1], type: 'int', keyset_safe: false, required: null, nullable: null, unsigned: null,
      min: null, max: null, len: null, max_len: null, min_len: null, one_of: null, default: null,
      array_of: null, scalar: null, format: null, compare: null, foreign_key: null, unique: null,
      auto_now: false, auto_now_add: false,
    });
    // STRICT, the SAME bytes (a request or standalone decode): refused.
    expect(() => read(hex, 'FieldRuleDto')).toThrowError(
      expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }),
    );
  });

  it('a string identifier is the invalid-identifier class at the struct site', () => {
    expect(() => read('81a178c0', 'FieldRuleDto')).toThrowError(
      expect.objectContaining({ kind: 'invalid-identifier' }),
    );
  });

  it('a map missing required path or type is the decode class', () => {
    expect(() => read('8101a3696e74', 'FieldRuleDto')).toThrowError(
      expect.objectContaining({ kind: 'decode' }),
    );
    expect(() => read('810091a161', 'FieldRuleDto')).toThrowError(
      expect.objectContaining({ kind: 'decode' }),
    );
    expect(() => read('8202c303c3', 'FieldRuleDto')).toThrowError(
      expect.objectContaining({ kind: 'decode' }),
    );
  });
});

describe('round C4k: the QueryRecord adapter', () => {
  it('the QueryRecord inventory pins exact cases and explicitly lists unpinned forms', () => {
    const allQueryRecordAccepted = vectors.filter((vector) => vector.type === 'QueryRecord' && vector.kind === 'accept').map((vector) => vector.name);
    const rejectedNames = vectors.filter((vector) => vector.type === 'QueryRecord' && vector.kind === 'reject').map((vector) => vector.name);
    const queryRecordRows = C4K_NESTED_ACCEPT_VECTORS.filter((row) => row.type === 'QueryRecord');
    expect([...QUERY_RECORD_PINNED_NAMES, ...QUERY_RECORD_ADAPTER_CONTROL_NAMES].sort()).toEqual([...allQueryRecordAccepted].sort());
    expect(QUERY_RECORD_UNPINNED_FORMS).toEqual(['QueryRecord::Direct(Big)', 'QueryRecord::Direct(Dec)', 'QueryRecord::Direct(Set)']);
    expect(queryRecordRows).toEqual([]);
    expect([...QUERY_RECORD_REJECT_NAMES].sort()).toEqual([...rejectedNames].sort());
    expect([...QUERY_RECORD_PINNED_NAMES, ...QUERY_RECORD_ADAPTER_CONTROL_NAMES, ...QUERY_RECORD_REJECT_NAMES].sort())
      .toEqual([...allQueryRecordAccepted, ...rejectedNames].sort());
  });

  it('pins non-finite top-level f64 values as typed decode rejects', () => {
    // The non-finite trio only; the wn8 typed reply rejects carry their own
    // classes (invalid-identifier / decode) pinned by the inventory above.
    const nonFiniteNames = [
      'queryrecord-reject-nan', 'queryrecord-reject-infinity', 'queryrecord-reject-negative-infinity',
    ] as const;
    for (const name of nonFiniteNames) {
      const vector = vectors.find((candidate) => candidate.name === name);
      expect(vector?.error, name).toBe('decode');
      expect(vector?.hex, name).toBe(QUERY_RECORD_REJECT_HEX[name]);
      // Wire mode refuses the bare f64 row record itself; the non-finite
      // check sits behind that refusal (`scalar is not a numeric row record`).
      expect(() => QUERY_RECORD_ADAPTER.read(new StrictReader(bytesOfHex(vector!.hex)), DEPTH), name).toThrowError(
        expect.objectContaining({ kind: 'decode', message: 'QueryRecord: scalar is not a numeric row record' }),
      );
    }
  });

  it('pins the typed reply rejects with their exact classes and bytes', () => {
    // Reserved reply id 3 is `invalid-identifier` (`ReplyTypeIdVisitor::visit_id`);
    // the empty typed plan payload misses its required members -> `decode`.
    // `queryrecord-reject-unknown-id-8` (`8108c0`) is `decode`: the registry
    // lane (SW6a, e5174a31b) re-pinned the shared JSON row — reply id 8 went
    // live in d316d6f47 (#2072), so the frame reaches the
    // `SeedSubscriptionLiveStatus` struct site, whose nil payload is the
    // serde invalid-type `decode` class (the Rust parity pin is
    // `query_record_unit_tests.rs`: ids 5/6/7 nil payloads are `Decode`,
    // never unknown identifiers). The JSON annotation now matches.
    const typedRejects: Readonly<Record<string, string>> = {
      'queryrecord-reject-reserved-id-3': 'invalid-identifier',
      'queryrecord-reject-unknown-id-8': 'decode',
      'queryrecord-reject-typed-plan-empty-map': 'decode',
    };
    for (const [name, kind] of Object.entries(typedRejects)) {
      const vector = vectors.find((candidate) => candidate.name === name);
      expect(vector?.error, name).toBe(kind);
      expect(vector?.hex, name).toBe(QUERY_RECORD_REJECT_HEX[name as keyof typeof QUERY_RECORD_REJECT_HEX]);
      expect(() => QUERY_RECORD_ADAPTER.read(new StrictReader(bytesOfHex(vector!.hex)), DEPTH), name).toThrowError(
        expect.objectContaining({ kind }),
      );
    }
  });

  it('round trips the wn8 typed reply accepts byte for byte through the adapter', () => {
    for (const name of QUERY_RECORD_ADAPTER_CONTROL_NAMES) {
      const vector = vectors.find((candidate) => candidate.name === name);
      expect(vector?.kind, name).toBe('accept');
      if (vector === undefined) throw new Error(`missing accept vector "${name}"`);
      const decoded = QUERY_RECORD_ADAPTER.read(new StrictReader(bytesOfHex(vector.hex)), DEPTH);
      const writer = new WireWriter();
      QUERY_RECORD_ADAPTER.write(writer, decoded, DEPTH);
      // A flipped row carries the unknown member its reader skips, so the
      // re-encode drops it: compare against `canonicalHex` when provided.
      expect(hexOf(writer.finish()), name).toBe(vector.canonicalHex ?? vector.hex);
    }
  });
  it('round trips the numeric row accepts (tags 22/23/24) to their canonical bytes through the adapter', () => {
    for (const name of QUERY_RECORD_PINNED_NAMES) {
      const vector = vectors.find((candidate) => candidate.name === name);
      expect(vector?.kind, name).toBe('accept');
      if (vector === undefined) throw new Error(`missing accept vector "${name}"`);
      const decoded = QUERY_RECORD_ADAPTER.read(new StrictReader(bytesOfHex(vector.hex)), DEPTH);
      const writer = new WireWriter();
      QUERY_RECORD_ADAPTER.write(writer, decoded, DEPTH);
      expect(hexOf(writer.finish()), name).toBe(vector.canonicalHex ?? vector.hex);
    }
  });
  it('enumerates the QueryRecord unpinned Big/Dec/Set forms and confirms they lack oracle accept names', () => {
    expect(QUERY_RECORD_UNPINNED_FORMS).toEqual([
      'QueryRecord::Direct(Big)', 'QueryRecord::Direct(Dec)', 'QueryRecord::Direct(Set)',
    ]);
    expect(QUERY_RESULT_UNPINNED_FORMS).toEqual([
      'QueryResult.value: QueryValue::Big', 'QueryResult.value: QueryValue::Dec', 'QueryResult.value: QueryValue::Set',
      'QueryResult.records: QueryRecord::Direct(Big)', 'QueryResult.records: QueryRecord::Direct(Dec)', 'QueryResult.records: QueryRecord::Direct(Set)',
    ]);
  });


  it('pins the Temporal and At vectors and enumerates unpinned variants', () => {
    const temporalNames = vectors.filter((vector) => vector.type === 'Temporal' && vector.kind === 'accept').map((vector) => vector.name);
    const atNames = vectors.filter((vector) => vector.type === 'At' && vector.kind === 'accept').map((vector) => vector.name);
    // Exact memberships: the JSON Temporal/At accept families are exactly the
    // pinned vectors (every other form is unpinned and enumerated below).
    expect([...TEMPORAL_PINNED_NAMES].sort()).toEqual([...temporalNames].sort());
    expect([...AT_PINNED_NAMES].sort()).toEqual([...atNames].sort());
    for (const name of TEMPORAL_PINNED_NAMES) {
      expect(vectors.find((vector) => vector.name === name)?.type, name).toBe('Temporal');
    }
    for (const name of AT_PINNED_NAMES) {
      expect(vectors.find((vector) => vector.name === name)?.type, name).toBe('At');
    }
    const latest = vectors.find((vector) => vector.name === 'temporal-latest');
    const asOf = vectors.find((vector) => vector.name === 'temporal-as-of');
    const versionZero = vectors.find((vector) => vector.name === 'at-version-zero');
    const timestampZero = vectors.find((vector) => vector.name === 'at-timestamp-zero');
    expect(latest?.hex).toBe('00');
    expect(asOf?.hex).toBe('81018100810009');
    expect(versionZero?.hex).toBe('810000');
    expect(timestampZero?.hex).toBe('810100');
    for (const name of [...TEMPORAL_UNPINNED_FORMS, ...AT_UNPINNED_FORMS]) {
      expect(vectors.some((vector) => vector.name === name)).toBe(false);
    }
    expect(TEMPORAL_UNPINNED_FORMS).toEqual(['Temporal::History']);
    expect(AT_UNPINNED_FORMS).toEqual([]);
  });

  it('pins the C4k-owned SelectExpr field leaf as an exact typed membership', () => {
    // The C4f table owns the whole `SelectExpr` family; the C4k round pins
    // exactly the field leaf as the read-chain shared golden: it must exist
    // as a `SelectExpr` accept with the exact oracle bytes AND as the
    // adapter's own row (so the exhaustive tables stay consistent).
    for (const name of SELECT_EXPR_PINNED_NAMES) {
      const vector = vectors.find((candidate) => candidate.name === name);
      expect(vector?.type, name).toBe('SelectExpr');
      expect(vector?.kind, name).toBe('accept');
      expect(vector?.hex, name).toBe('810481009101');
    }
    const tableRow = C4K_NESTED_ACCEPT_VECTORS.filter((row) => row.type === 'SelectExpr').map((row) => row.name);
    expect([...SELECT_EXPR_PINNED_NAMES].sort()).toEqual([...tableRow].sort());
  });
});

describe('round C4k remainder: the admitted read/DDL structs and cursor roots', () => {
  it('create_cursor root-to-SelectExpr accepts at the derived bound and rejects one past', () => {
    const request = REQUEST_IDS['create_cursor'];
    const fields = REQUEST_FIELDS['create_cursor'];
    const readQuery = SLICE_STRUCT_TABLES['ReadQuery']?.fields;
    const select = SLICE_STRUCT_TABLES['Select']?.fields;
    const selectItem = SLICE_EXT_ENUM_TABLES['SelectItem']?.variants[6]?.fields;
    const expr = SLICE_EXT_ENUM_TABLES['SelectExpr']?.variants[0]?.fields;
    if (request === undefined || fields === undefined || readQuery === undefined || select === undefined || selectItem === undefined || expr === undefined) {
      throw new Error('generated SelectExpr root tables changed');
    }
    expect(fields[2]?.type).toBe('ReadQuery');
    expect(readQuery[1]?.type).toBe('Select');
    expect(select[0]?.type).toBe('SelectItem');
    expect(selectItem[0]?.type).toBe('SelectExpr');
    expect(expr[0]?.type).toBe('SelectExpr');

    const rootDepth = SLICE_DEPTH_BUDGET;
    // Depth trace over `root/payload.ts` (`readStructPayload` ->
    // `readFieldValue` -> the slice codec of `root/nested.ts`): one
    // `readSliceValue` level per generated-graph frame — the create_cursor
    // root payload reads `ReadQuery` at the full budget, `Select` at
    // budget-1, the `SelectItem` at budget-2, and each recursive `SelectExpr`
    // frame at budget-3, budget-4, ... (one frame per level; the leaf frame
    // with only the scalar `path` member consumes its level and nothing
    // more). The accepted chain depth is therefore SLICE_DEPTH_BUDGET - 3
    // SelectExpr frames and one more frame strands the next frame at 0.
    const exprDepth = rootDepth - 3;
    expect(rootDepth).toBe(6);
    expect(exprDepth).toBe(3);
    // SelectExpr field leaf with the NUMERIC field-id path `[1]`
    // (select_expr_tests.rs: the `path` member is the IdPath grammar).
    const leaf = new Uint8Array([0x81, 0x04, 0x81, 0x00, 0x91, 0x01]);
    const wrapAdd = (inner: Uint8Array): Uint8Array => bytes([0x81, 0x00, 0x82, 0x00], inner, [0x01], leaf);
    const exprValue = (extraFrames: number): Uint8Array => {
      let wire: Uint8Array = leaf;
      for (let level = 0; level < extraFrames; level += 1) wire = wrapAdd(wire);
      return wire;
    };
    // The SelectItem Expression payload carries the required alias member 1
    // (read/core/select.rs `validate_select_items`: alias == ordinal).
    const selectItemValue = (wire: Uint8Array): Uint8Array => bytes([0x81, 0x06, 0x82, 0x00], wire, [0x01, 0x00]);
    const selectValue = (wire: Uint8Array): Uint8Array => bytes([0x82, 0x00, 0x91], selectItemValue(wire), [0x01, 0xc2]);
    const readQueryValue = (wire: Uint8Array): Uint8Array => payloadMap(
      [0, new Uint8Array([0xa5, 0x75, 0x73, 0x65, 0x72, 0x73])], [1, selectValue(wire)],
    );
    // Member 4 `scopes` is mandatory at v5 (db_message.rs CreateCursor; the
    // SS B.6 scope table `[[repo, bin16]]`).
    const scopesValue = bytes([0x91, 0x92, 0xa4, 0x6d, 0x61, 0x69, 0x6e, 0xc4, 0x10], new Uint8Array(16));
    const frame = (wire: Uint8Array): Uint8Array => rootPayload(request.id, payloadMap(
      [0, new Uint8Array([4])], [1, new Uint8Array([0xa3, 0x64, 0x62, 0x30])],
      [2, readQueryValue(wire)], [3, new Uint8Array([50])],
      [4, scopesValue],
    ));

    const accepted = decodeDbRequest(frame(exprValue(exprDepth - 1)));
    expect(accepted).toMatchObject({ op: 'create_cursor', query: { select: { items: [{ variant: 'expr' }] } } });
    assertDepthError(() => decodeDbRequest(frame(exprValue(exprDepth))), 'SelectExpr', true);
  });

  it('recursive Filter: accept at the derived limit (6 Filter frames), refuse one past (7)', () => {
    // One slice-depth level per recursive adapter frame
    // (`adapters/impl/c4e/filter.ts` read/write, `budget - 1` per frame).
    // Frame grammar per `not` level: `81 15` (variant map) + `81 00`
    // (payload member map, member 0 = the boxed Filter); the leaf is
    // `is_null` (id 9), itself a Filter frame, with the one-element
    // FieldPath array `91 01` — field ids, the canonical grammar of the
    // accepted vector `filter-eq-string` (`91 01`, field id 1). Five `not`
    // frames + the leaf = 6 Filter frames exactly; six `not` frames = 7,
    // one past.
    const atLimit = '81158100'.repeat(5) + '810981009101';
    expect(() => read(atLimit, 'Filter')).not.toThrow();
    const onePast = '81158100'.repeat(6) + '810981009101';
    expect(() => read(onePast, 'Filter')).toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('recursive SelectExpr: accept at the derived limit (6 frames), refuse one past (7)', () => {
    // The generated `Box<SelectExpr>` recursion (variant 0 `add`, members
    // left 0 / right 1) consumes one level per generated-graph frame; the
    // leaf is variant 4 `field` with the string array. Every frame is one
    // depth level of `readSliceValue`.
    const leaf = '810481009101'; // the numeric field-id path `[1]`
    const expr = (inner: string): string => `81008200${inner}01${leaf}`;
    const atLimit = expr(expr(expr(expr(expr(leaf)))));
    expect(() => read(atLimit, 'SelectExpr')).not.toThrow();
    const onePast = expr(atLimit);
    expect(() => read(onePast, 'SelectExpr')).toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('the Select path: accept the full Select -> SelectItem -> SelectExpr chain at the limit, refuse one past', () => {
    // The longest generated chain through `Select`, now reached from the
    // admitted `ReadQuery`: Select (map2 {0: items, 1: distinct}) ->
    // SelectItem variant 6 `expr` -> three nested `add` SelectExpr frames
    // -> the `field` leaf = 6 frames exactly (one past: four nested frames).
    const leaf = '810481009101'; // the numeric field-id path `[1]`
    const expr1 = `81008200${leaf}01${leaf}`;
    const expr2 = `81008200${expr1}01${leaf}`;
    const expr3 = `81008200${expr2}01${leaf}`;
    // The SelectItem Expression payload carries the required alias member 1
    // (read/core/select.rs `validate_select_items`: alias == ordinal 0).
    const selItem = `81068200${expr3}0100`;
    const atLimit = `820091${selItem}01c2`;
    expect(() => read(atLimit, 'Select')).not.toThrow();
    const expr4 = `81008200${expr3}01${leaf}`;
    const onePast = `82009181068200${expr4}010001c2`;
    expect(() => read(onePast, 'Select')).toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('the OLD generic readValue path at its own actual boundary (MAX_SKIP_DEPTH)', () => {
    // The named decoder's generic `readValue` is bounded by the physical
    // `MAX_SKIP_DEPTH` (256), not by the slice graph: exactly 256 nested
    // fixarray headers with a scalar leaf are accepted, 257 are a typed
    // `decode` refusal (the carried-forward guard of task #2142).
    const atLimit = new Uint8Array(MAX_SKIP_DEPTH + 1);
    atLimit.fill(0x91, 0, MAX_SKIP_DEPTH);
    atLimit[MAX_SKIP_DEPTH] = 0x01;
    expect(() => new StrictReader(atLimit).readValue()).not.toThrow();
    const onePast = new Uint8Array(MAX_SKIP_DEPTH + 2);
    onePast.fill(0x91, 0, MAX_SKIP_DEPTH + 1);
    onePast[MAX_SKIP_DEPTH + 1] = 0x01;
    expect(() => new StrictReader(onePast).readValue()).toThrowError(
      expect.objectContaining({ kind: 'decode' }),
    );
  });
});

/** Deterministic JSON text with bigint literals spelled `123n`, so decoded
 * values (bigint u64 members) compare equal to the expected named forms. */
function stable(value: unknown): string {
  return JSON.stringify(value, (_key, item) => (typeof item === 'bigint' ? `${item}n` : item))
    .replace(/"([0-9]+)n"/g, '$1n');
}

describe('round C4k remainder: the admitted read/DDL structs and cursor roots', () => {
  // Every hex is the exact NUMERIC golden of the oracle branch
  // `wire-dict-4-oracle-c4k2b` (f1ec38025); the rows carry the exact TS
  // named forms (see c4k-standalone-vectors.ts for the recounts).
  const HEXES: Readonly<Record<string, string>> = {
    'field-rule-full-numeric': 'de001500910101a3696e7402c303c304c205c30681000507810009080309070a010b9201a1780c81022a0da3696e740ea1730fa475756964108200910201a13e118300a174019103020112c313c314c3',
    'select-all': '8200910001c2',
    'select-field-alias-distinct': '820091810182009101010001c3',
    'select-expr-field': '810481009101',
    'temporal-latest': '00',
    'at-timestamp-zero': '810100',
    'at-version-zero': '810000',
    'readquery-smallest': '8200a57573657273018200910001c2',
    'readquery-nested-cond': '8300a57573657273018200910001c20281008200910101810b81008300810981009102018105a572656164790200',
    'readquery-full': '830092a3686f74a57573657273018200910001c2058100820005010a',
    'temporal-as-of': '81018100810009',
    'queryresult-empty': '810190',
    // The qtm5 rewrite refreshed the QueryResult rows to the production
    // bytes (tag-24 numeric row records; `query_result_tests.rs`).
    'queryresult-rows': '810192811881000781188100a178',
    'queryresult-full': '8b0086000901000504060507c308000192811881000781188100a178028400a3696478010a020203030386000401010201030204c305c204a6616e737765720583000301a26933020b06c30792030408918200a17401b03131313131313131313131313131313109b0313131313131313131313131313131310a8101810007',
    'queryresult-reflective-key': '82019004c7050292cd012c07',
    'add-schema-rule-full': '8300a5757365727301a46d61696e028400910101a6737472696e6703c30a02',
    'create-table-minimal': '8200a17401a46d61696e',
    'create-table-full': '8500a5757365727301a3686f7402c3038200cd0e10010004918400910101a6737472696e6703c30a02',
    'set-table-schema-minimal': '8300a5757365727301a46d61696e0290',
    'set-table-schema-full': '8400a5757365727301a46d61696e02918400910101a6737472696e6703c30a020303',
  };

  it('every remainder golden round trips through the slice codec byte for byte', () => {
    // EXHAUSTIVE named-key enumeration: the closed set of every C4k vector
    // row must match both the exact literal map and the shared-vector inventory.
    const rowNames = C4K_NESTED_ACCEPT_VECTORS.map((row) => row.name);
    expect([...C4K_NESTED_PINNED_NAMES].sort()).toEqual([...rowNames].sort());
    expect([...C4K_NESTED_PINNED_NAMES].sort()).toEqual([...Object.keys(HEXES)].sort());
    const vectorNames = vectors.filter((vector) => C4K_NESTED_PINNED_NAMES.includes(vector.name as (typeof C4K_NESTED_PINNED_NAMES)[number])).map((vector) => vector.name);
    expect([...C4K_NESTED_PINNED_NAMES].sort()).toEqual([...vectorNames].sort());
    const failures: string[] = [];
    for (const row of C4K_NESTED_ACCEPT_VECTORS) {
      const hex = HEXES[row.name];
      if (hex === undefined) {
        failures.push(`${row.name}: missing named golden`);
        continue;
      }
      let decoded: unknown;
      try {
        decoded = read(hex, row.type);
        if (write(row.type, decoded) !== hex) failures.push(`${row.name}: write mismatch`);
        if (stable(decoded) !== stable(row.expected)) failures.push(`${row.name}: named-form mismatch`);
      } catch (error) {
        failures.push(`${row.name}: ${String(error)}`);
      }
    }
    expect(failures, 'every remainder golden exercised').toEqual([]);
  });

  it('the shared QueryResult and FieldRuleDto accept rows decode and round trip byte for byte', () => {
    // The qtm5 rewrite refreshed the shared rows to the production bytes:
    // `queryresult-rows` / `queryresult-full` carry the tag-24 numeric row
    // records (`read/core/results/query_record.rs` numeric_record) and
    // `field-rule-full-numeric` the numeric IdPath members
    // (`admin/types/db/schema_ops.rs` FULL_NUMERIC). Every row decodes
    // through the slice codec and re-encodes byte for byte; the Rust-correct
    // reflective-key frame keeps its exact round trip.
    for (const name of ['queryresult-rows', 'queryresult-full', 'queryresult-reflective-key', 'field-rule-full-numeric']) {
      const row = vectors.find((vector) => vector.name === name);
      expect(row?.kind, name).toBe('accept');
      const type = name === 'field-rule-full-numeric' ? 'FieldRuleDto' : 'QueryResult';
      expect(write(type, read(row!.hex, type)), name).toBe(row!.hex);
    }
  });

  it('typed rejects: the undeclared member id and the DDL-op scalar site are the decode class', () => {
    // fixmap(4) {0:"t", 1:"main", 2:rule, 3:nil} — the trailing id 3 is
    // beyond AddSchemaRuleOp's 0..2 under deny_unknown_fields
    // (add_schema_rule_op_tests.rs reject test).
    expect(() => read('8400a17401a46d61696e02840091a46e616d6501a6737472696e6703c30a0203c0', 'AddSchemaRuleOp'))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
    // fixmap(2) {0:"t", 5:nil} — id 5 beyond CreateTableOp's 0..4
    // (create_table_op_tests.rs reject test).
    expect(() => read('8200a17405c0', 'CreateTableOp'))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
    // fixmap(4) {0:"t", 1:"main", 2:[], 4:nil} — id 4 beyond
    // SetTableSchemaOp's 0..3 (set_table_schema_op_tests.rs reject test).
    expect(() => read('8400a17401a46d61696e029004c0', 'SetTableSchemaOp'))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('the create_cursor root round trips its exact golden bytes', () => {
    // The CURRENT shared-JSON row `create-cursor-root` (the v5 scope fence):
    // root map1 {17: {0: query_version 5, 1: "app", 2: smallest ReadQuery,
    // 3: 50, 4: [["main", bin16 zeros]]}} — the same v5 member-4 frame SHAPE
    // cursor_roots_tests.rs CREATE_CURSOR_NUMERIC pins (with that oracle's
    // own db "db0" and Inc 00..0f), carrying the shared fixture's db "app"
    // and all-zero incarnation. `scopes` is mandatory at v5
    // (db_message.rs 309-326 + 497-600).
    const hex = '811185000501a3617070028200a57573657273018200910001c20332049192a46d61696ec41000000000000000000000000000000000';
    const value = { op: 'create_cursor', query_version: 5, db: 'app',
      query: { from: { repo: 'main', table: 'users' }, select: { items: ['all'], distinct: false },
        where: null, group_by: null, order_by: null, pagination: 'None', count_total: false,
        temporal: 'latest', with_version: false, explain: false },
      page_size: 50,
      scopes: [{ repo: 'main', incarnation: new Uint8Array(16) }] };
    const decoded = decodeDbRequest(bytesOfHex(hex));
    expect(decoded).toEqual(value);
    expect(hexOf(encodeDbRequest(value as { op: string }))).toBe(hex);
  });

  it('the cursor_page root round trips its exact golden bytes', () => {
    // cursor_roots_tests.rs CURSOR_PAGE_NUMERIC (11 bytes): root map1
    // {22: {0: 42, 1: QueryResult::default(), 2: false}}.
    const hex = '811683002a0181019002c2';
    const value = { kind: 'cursor_page', cursor_id: 42, page: {
      receipt: null, records: [], stats: null, pagination: null, value: null,
      explain: null, skipped: false, versions: null, corrupt_records: [],
      op_id: null, ddl_status: null }, has_more: false };
    const decoded = decodeDbResponse(bytesOfHex(hex));
    expect(decoded).toEqual(value);
    expect(hexOf(encodeDbResponse(value as { kind: string }))).toBe(hex);
  });

  it('the record root round trips its exact golden bytes', () => {
    // The retired RECORD_NUMERIC `81 1b 81 00 07` is gone: wire mode has no
    // bare Direct rows, so the record root now carries the canonical tag-24
    // numeric row `Result(Int(7), None)` = {27: {0: {24: {0: 7}}}} (the same
    // records form the POPULATED_NUMERIC cursor-page golden pins:
    // `91 81 18 81 00 07`).
    const hex = '811b81008118810007';
    const value = { kind: 'record', record: { rowKind: 'result', value: 7 } };
    const decoded = decodeDbResponse(bytesOfHex(hex));
    expect(decoded).toEqual(value);
    expect(hexOf(encodeDbResponse(value as { kind: string }))).toBe(hex);
  });

  it('the two-entry root map and the nil Record payload are the MultipleEntries / decode classes', () => {
    // cursor_roots_tests.rs cursor_roots_reject_unknown_tag_and_wrong_member_count:
    // a clean CreateCursor first entry followed by a second entry is
    // MultipleEntries; Record id 27 with a nil payload is Decode.
    // The CURRENT shared-JSON row `reject-create-cursor-two-entry-root`:
    // a clean v5 CreateCursor first entry (with member 4 scopes) followed by
    // a SECOND ENTRY whose nil KEY is the frame's final byte `c0` (the
    // exactly-one-entry check fires after skipping it — the value never
    // arrives) is MultipleEntries.
    const twoEntries = '821185000501a3617070028200a57573657273018200910001c20332049192a46d61696ec4100000000000000000000000000000000000c0';
    expect(() => decodeDbRequest(bytesOfHex(twoEntries)))
      .toThrowError(expect.objectContaining({ kind: 'multiple-entries' }));
    expect(() => decodeDbResponse(bytesOfHex('811bc0')))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('every remainder exclusion is enumerated by name', () => {
    // Named exclusions (NOT silently skipped):
    // - the Rust NAMED-decoder bytes (rmp_serde::to_vec_named / from_slice)
    //   of ReadQuery/QueryResult/the three ops are pinned by the Rust
    //   oracles ONLY — the TS slice codec pins the NUMERIC wire form, and
    //   the TS named form is the readSliceValue named-form convention
    //   (asserted above), not the Rust named bytes;
    // - the `StrictIdsError::PositionalStruct` and named
    //   `deny_unknown_fields` reject frames of the three ops
    //   (add_schema_rule/create_table/set_table_schema *_op_tests.rs) are
    //   Rust-decoder classes with no TS counterpart vector (the TS slice
    //   codec never accepts positional payloads by construction);
    // - QueryRecord and QueryResult leave Big/Dec/Set unpinned (see the
    //   named form arrays above); their converted-oracle headers have no
    //   literal bytes for these QueryValue slots.
    // - `Temporal::History` has no standalone oracle literal; its fields are
    //   described by the ReadQuery type but that golden uses AsOf instead.
    // - Both `At::Version` and `At::Timestamp(0)` are exact oracles in the
    //   temporal/At controls; the zero version/timestamp standalone frames
    //   are included in HEXES above.
    expect(Object.keys(HEXES).length).toBe(C4K_NESTED_PINNED_NAMES.length);
    expect(QUERY_RESULT_UNPINNED_FORMS.length).toBe(6);
  });
});
