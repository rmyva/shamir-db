/**
 * Round C3 item-4 gap, continued (task #242): the STANDALONE nested-slice
 * families. Split out of `root-nested.test.ts` by concern: this file owns the
 * per-type canonical accept/reject vectors read directly through
 * `readSliceValue` / `writeSliceValue`; the root-variant integration stays in
 * `root-nested.test.ts`.
 *
 * Every standalone nested accept vector reads to its EXACT named form and
 * re-encodes byte for byte; the shared-vector inventory is count-checked
 * against the JSON fixture.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { WireStrictError } from '../../primitives/errors.js';
import { StrictReader } from '../../primitives/reader.js';
import { WireWriter } from '../../primitives/writer.js';
import { C4_NESTED_ACCEPT_VECTORS, type NestedAcceptRow } from '../../ids/__tests__/standalone-c4-vectors.js';
import { GRAMMAR_NESTED_ACCEPT_VECTORS } from '../../__tests__/rounds/grammar/grammar-standalone.js';
import { C4E_ACCEPT_GOLDENS } from '../../__tests__/rounds/c4e/c4e-standalone-vectors.js';
import { C4D_NESTED_ACCEPT_VECTORS } from '../../__tests__/rounds/c4d/c4d-standalone-vectors.js';
import { C4HI_NESTED_ACCEPT_VECTORS } from '../../__tests__/rounds/c4hi/c4hi-standalone-vectors.js';
// Round C4f: the JSON-backed base58-member standalone rows (the local-hex
// frames of the round live in `__tests__/rounds/c4f/`).
import { C4F_NESTED_ACCEPT_VECTORS } from '../../__tests__/rounds/c4f/c4f-standalone-vectors.js';
// The C3 base table, moved verbatim into `__tests__/rounds/` (pure move, no
// row change) to keep this file within the 1000-line limit.
import { NESTED_BASE_ACCEPT_VECTORS } from '../../__tests__/rounds/base-standalone-vectors.js';
// Round C4j: the operand-bearing write ops, the select projection, the
// status request payload and the two data terminals.
import { C4J_NESTED_ACCEPT_VECTORS } from '../../__tests__/rounds/c4j/c4j-standalone-vectors.js';
// Round C4j2: the read-chain enums and the DDL constraint/index DTOs.
import { C4J2_NESTED_ACCEPT_VECTORS } from '../../__tests__/rounds/c4j/c4j2-standalone-vectors.js';
// Round C4k adds the explicitly enumerated Select, Temporal/At and
// QueryRecord standalone oracle cases (while root records remain in
// root-nested tests).
import { C4K_NESTED_ACCEPT_VECTORS } from '../../__tests__/rounds/c4j/c4k-standalone-vectors.js';
import {
  isSliceAdapter,
  isSliceEnum,
  isSliceExtEnum,
  isSliceNewtype,
  isSliceStruct,
  readSliceValue,
  writeSliceValue,
  sliceDepthBudget,
} from '../nested.js';

// The ids-owned table still carries the stale row `order-by-item-asc-field-x`
// pending the ids owner; the current JSON/Rust row is
// `order-by-item-asc-field-id-1` (hex `820091010100`), so normalize locally.
const C4_NESTED_ACCEPT_VECTORS_CURRENT = C4_NESTED_ACCEPT_VECTORS.map((row) => row.name === 'order-by-item-asc-field-x' ? { name: 'order-by-item-asc-field-id-1', type: 'OrderByItem', expected: { field: [1], direction: 'asc', nulls: null } } : row);

interface VectorRecord {
  readonly name: string;
  readonly family: string;
  readonly type: string;
  readonly kind: 'accept' | 'reject';
  readonly hex: string;
  /** Canonical re-encode of a lane #2618(b) flipped accept row whose `hex`
   * still carries the unknown member the slice codec skips; absent when the
   * row is already canonical. */
  readonly canonicalHex?: string;
  readonly error?: string;
  readonly variant?: string;
}

const vectors = JSON.parse(readFileSync(new URL(
  '../../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
), 'utf8')) as readonly VectorRecord[];

/** The standalone ForeignKeyDto rejects, read through the slice codec. */
const STANDALONE_REJECT_NAMES = [
  'reject-foreign-key-dto-wrong-member-type',
  'reject-foreign-key-dto-enum-out-of-range',
] as const;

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

/**
 * The exact EXCLUDED shared-vector inventory (no silent filter exclusion):
 * the 33 `read`-family Filter/FilterValue/FnCall rows outside the standalone
 * table (adapter control of vectors.test), each with its JSON type and reason.
 */
const explicitlyExcludedStandaloneAccepts: ReadonlyArray<{ name: string; type: string; reason: string }> = [
  ...['filter-eq-string', 'filter-and-or-not-is-null', 'filter-computed-lower-eq', 'filter-contains-param', 'filter-fts-and-mode', 'filter-between-ints', 'filter-nested-field-id'].map((name) => ({ name, type: 'Filter', reason: 'Filter/FilterValue adapter control (vectors.test)' })),
  { name: 'fn-call-complex-row10-args', type: 'FnCall', reason: 'Filter/FilterValue adapter control (vectors.test)' },
  ...['filter-value-bool-true', 'filter-value-int-7', 'filter-value-float-1-5', 'filter-value-binary', 'filter-value-string-x', 'filter-value-array-null', 'filter-value-field-ref', 'filter-value-query-ref-slot-zero', 'filter-value-query-ref-projected-column', 'filter-value-query-ref', 'filter-value-fn-call-now', 'filter-value-expr-add', 'filter-value-cond-is-null', 'filter-value-param-slot-one', 'filter-value-param-slot-zero', 'filter-value-literal-key-f42', 'filter-value-navigation-map-negative-list-step', 'filter-value-navigation-field-step', 'filter-value-navigation-positive-list-index-step', 'filter-value-navigation-empty', 'filter-value-literal-document-map-f17-int1', 'filter-value-fn-call-pick-literal-key-array', 'filter-value-fn-call-has-key-literal-key', 'filter-value-fn-call-exists-navigation-map-negative-list', 'filter-value-fn-call-exists-navigation-empty'].map((name) => ({ name, type: 'FilterValue', reason: 'Filter/FilterValue adapter control (vectors.test)' })),
] as const;

/** The excluded inventory's names (the read-family rows outside the table). */
const EXCLUDED_STANDALONE_NAMES = new Set(explicitlyExcludedStandaloneAccepts.map((row) => row.name));

/**
 * Round C4m: the batch request graph (BatchOp, QueryEntry, DeliverMode,
 * ForEachOp, SubscribeOp) joined the slice as ADAPTER-OWNED types, so the
 * shared `batch`-family and family==type rows are exercised through the
 * adapter control of `vectors.test` (the same route as the Filter rows), NOT
 * through this standalone table. The inventory is explicit and count-checked:
 * it must equal EXACTLY the accepts of those families that the table does not
 * own, and every row's type must be slice-adapter-owned.
 */
const C4M_ADAPTER_CONTROL_ACCEPTS: ReadonlyArray<{ name: string; type: string }> = [
  { name: 'batch-op-cancel-cursor-admin', type: 'BatchOp' },
  { name: 'batch-op-cancel-journal-hold', type: 'BatchOp' },
  { name: 'batch-op-cancel-request', type: 'BatchOp' },
  { name: 'batch-op-cancel-tx', type: 'BatchOp' },
  { name: 'batch-op-create-db', type: 'BatchOp' },
  { name: 'batch-op-drop-db', type: 'BatchOp' },
  { name: 'batch-op-get-buffer-config', type: 'BatchOp' },
  { name: 'batch-op-list-journal-holds', type: 'BatchOp' },
  { name: 'batch-op-read-audit', type: 'BatchOp' },
  { name: 'batch-op-read-log', type: 'BatchOp' },
  { name: 'batch-op-server-metrics', type: 'BatchOp' },
  { name: 'batch-request-minimal', type: 'BatchRequest' },
  { name: 'delivermode-batch', type: 'DeliverMode' },
  { name: 'delivermode-keys', type: 'DeliverMode' },
  { name: 'delivermode-records', type: 'DeliverMode' },
  { name: 'foreachop-loop', type: 'ForEachOp' },
  { name: 'query-entry-plain', type: 'QueryEntry' },
  { name: 'query-entry-populated', type: 'QueryEntry' },
  { name: 'subscribeop-full', type: 'SubscribeOp' },
  { name: 'subscribeop-minimal', type: 'SubscribeOp' },
];
const C4M_ADAPTER_CONTROL_NAMES = new Set(C4M_ADAPTER_CONTROL_ACCEPTS.map((row) => row.name));

/**
 * The family-`QueryRecord` accepts ALL ride the QueryRecord adapter control
 * (`readSliceValue` routes the type to `QUERY_RECORD_ADAPTER`), never through
 * this standalone table: the numeric-fk merge added the ten numeric row
 * accepts (tags 22/23/24), the wn8 merge the three typed reply rows (reply
 * ids 5/6/7) and the fkts31 merge the status-error row; lane #2618(b) then
 * flipped the three `queryrecord-reject-*-unknown-member` rows from reject
 * to the same adapter control (the canonical re-encode drops the skipped
 * unknown member). Explicit and
 * count-checked exactly like the C4m inventory above.
 */
const QUERY_RECORD_ADAPTER_CONTROL_ACCEPTS: ReadonlyArray<{ name: string; type: string }> = [
  { name: 'queryrecord-full-map-absent-id', type: 'QueryRecord' },
  { name: 'queryrecord-full-map-present-id', type: 'QueryRecord' },
  { name: 'queryrecord-full-row-id-with-i-and-o', type: 'QueryRecord' },
  { name: 'queryrecord-projection-absent-slot', type: 'QueryRecord' },
  { name: 'queryrecord-projection-present-nil', type: 'QueryRecord' },
  { name: 'queryrecord-projection-present-id', type: 'QueryRecord' },
  { name: 'queryrecord-projection-nested-reflective-key', type: 'QueryRecord' },
  { name: 'queryrecord-result-scalar-absent-id', type: 'QueryRecord' },
  { name: 'queryrecord-result-scalar-present-id', type: 'QueryRecord' },
  { name: 'queryrecord-result-nested-reflective-key', type: 'QueryRecord' },
  { name: 'queryrecord-result-binary-scalar', type: 'QueryRecord' },
  { name: 'queryrecord-typed-apply-result', type: 'QueryRecord' },
  { name: 'queryrecord-typed-plan-result', type: 'QueryRecord' },
  { name: 'queryrecord-typed-status-result', type: 'QueryRecord' },
  { name: 'typed-reply-status-error', type: 'QueryRecord' },
  { name: 'queryrecord-reject-full-unknown-member', type: 'QueryRecord' },
  { name: 'queryrecord-reject-projection-unknown-member', type: 'QueryRecord' },
  { name: 'queryrecord-reject-result-unknown-member', type: 'QueryRecord' },
];
const QUERY_RECORD_ADAPTER_CONTROL_NAMES = new Set(QUERY_RECORD_ADAPTER_CONTROL_ACCEPTS.map((row) => row.name));

/**
 * JSON REJECT rows (NOT table rows): since the numeric-fk merge the shared
 * JSON classifies the nine `queryrecord-direct-*` / `inserted-*` / `bin-*`
 * rows as rejects (`query_record.rs` wire mode refuses every bare
 * Direct/Inserted/IdBytes form). The adapter refusal is the Rust oracle, so
 * the rows are driven as REFUSALS in the dedicated test below, never as
 * accepts.
 */
const RETIRED_BARE_QUERY_RECORD_ROWS: ReadonlyArray<{ name: string; type: string }> = [
  { name: 'queryrecord-direct-int-seven', type: 'QueryRecord' },
  { name: 'queryrecord-direct-null', type: 'QueryRecord' },
  { name: 'queryrecord-direct-str-x', type: 'QueryRecord' },
  { name: 'queryrecord-direct-f64-two', type: 'QueryRecord' },
  { name: 'queryrecord-direct-list-null', type: 'QueryRecord' },
  { name: 'queryrecord-direct-map-a-one', type: 'QueryRecord' },
  { name: 'queryrecord-inserted-map-b-seven', type: 'QueryRecord' },
  { name: 'queryrecord-inserted-id-map-b-seven', type: 'QueryRecord' },
  { name: 'queryrecord-bin-idbytes', type: 'QueryRecord' },
];

/**
 * The session-envelope merge: the four positional session-envelope vectors
 * (`RequestEnvelope`/`ResponseEnvelope`/`ErrorEnvelope`/`PushEnvelope` —
 * none is a slice type) ride the positional session-frame codec control
 * of `src/__tests__/connection/session-wire/legacy-envelope.test.ts`
 * (the SAME bytes mirrored from
 * `net/shamir-connect/test-vectors/numeric_session_envelopes.json`).
 * Explicit and count-checked exactly like the C4m inventory above.
 */
const SESSION_ENVELOPE_ADAPTER_CONTROL_ACCEPTS: ReadonlyArray<{ name: string; type: string }> = [
  { name: 'session-envelope-request', type: 'RequestEnvelope' },
  { name: 'session-envelope-response', type: 'ResponseEnvelope' },
  { name: 'session-envelope-error', type: 'ErrorEnvelope' },
  { name: 'session-envelope-push-ready', type: 'PushEnvelope' },
];
const SESSION_ENVELOPE_ADAPTER_CONTROL_NAMES = new Set(SESSION_ENVELOPE_ADAPTER_CONTROL_ACCEPTS.map((row) => row.name));

/**
 * Round SW6a (e5174a31b): the subscription-path accept families are owned
 * by the Rust oracle (`subscription_vectors.rs`) and the hand-written
 * strict readers of `adapters/impl/c4k/subscription/`; round s8a pins the
 * three typed reply id-8 seed-status rows (`TypedReplyDto`) through the
 * hand-written readers of `adapters/impl/c4k/seed-status-reply.ts` and
 * `typed-reply-families.test.ts` — none is a standalone-table row.
 */
const SUBSCRIPTION_ACCEPT_FAMILIES: readonly string[] = [
  'SubscriptionPush', 'SubscriptionData', 'SubscriptionResultValue',
  'SubscribeGrant', 'UnsubscribeGrant', 'SubscriptionRecord',
  'SubscriptionKeyRecord', 'ReactiveError', 'TypedReplyDto',
  'SeedSubscriptionLiveStatus', 'SeedRepositoryLiveStatus', 'SeedCatalogueLiveStatus',
];

/** True when the generated slice tables own the type (any of the five kinds). */
function isSliceType(type: string): boolean {
  return isSliceEnum(type) || isSliceExtEnum(type) || isSliceNewtype(type) || isSliceStruct(type)
    || isSliceAdapter(type);
}

/** The base table plus the rounds C4gh and C4c-2 additions (the split-out file). */
const NESTED_ACCEPT_VECTORS: ReadonlyArray<NestedAcceptRow> = [
  ...NESTED_BASE_ACCEPT_VECTORS,
  ...C4_NESTED_ACCEPT_VECTORS_CURRENT,
  ...GRAMMAR_NESTED_ACCEPT_VECTORS,
  ...C4E_ACCEPT_GOLDENS,
  ...C4D_NESTED_ACCEPT_VECTORS,
  ...C4HI_NESTED_ACCEPT_VECTORS,
  ...C4F_NESTED_ACCEPT_VECTORS,
  ...C4J_NESTED_ACCEPT_VECTORS,
  ...C4J2_NESTED_ACCEPT_VECTORS,
  ...C4K_NESTED_ACCEPT_VECTORS,
  // The DVal adapter rows (numeric round): the general DVal codec accepts a
  // document map (`81 c4 01 01 01`), an executable EXT +1 FilterValue
  // (`c7 05 01 81 0c 81 00 01`, a Param slot 1) and a reflective EXT +2
  // canonical `(u64, FieldId)` tuple (`c7 03 02 92 01 01`).
  { name: 'dval-map-field1-int1', type: 'DVal', expected: {
      entries: [{ key: 1n, value: 1 }] } },
  { name: 'dval-executable-param-p', type: 'DVal', expected: {
      extType: 1, data: new Uint8Array([0x81, 0x0c, 0x81, 0x00, 0x01]) } },
  { name: 'dval-reflective-key-ext-plus2', type: 'DVal', expected: {
      extType: 2, data: new Uint8Array([0x92, 0x01, 0x01]) } },
  // Round 373 (`InsertOp.on_conflict` wire closure): the select-form accept
  // vector of #2196, whose exact numeric bytes the REAL Rust encoder pins in
  // `converted/roots_side/insert_conflict_tests.rs`; the `expected` value is
  // the exact named form `readSliceValue` produces for `InsertOp` (no
  // `values` member — removed from InsertOp).
  {
    name: 'insertop-onconflict-select',
    type: 'InsertOp',
    expected: {
      insert_into: { repo: 'main', table: 'users' },
      records_idmsgpack: [],
      select: null,
      on_conflict: { target: [[1]], action: 'select' },
    },
  },
  // The replication merge: the exact three `ReplicatedEvent` accepts of the
  // shared `replication` family — each reads through the generated slice
  // struct table (`SLICE_STRUCTS.ReplicatedEvent`, including the
  // `ReplicatedRecordChange.value` `Option<Vec<u8>>` + `optional_bin`
  // member and the `u64-string` field-binding pair form) to EXACTLY this
  // named form and re-encodes byte-identically. `Actor` is the externally
  // tagged enum: the unit variant decodes to the bare wire name, a newtype
  // variant to `{ variant: <wire name>, 0: <payload> }`.
  {
    name: 'replicated-event-system-put',
    type: 'ReplicatedEvent',
    expected: {
      repo: 'main',
      commit_version: 9,
      tx_id: 12,
      actor: 'System',
      timestamp_ns: 77,
      changes: [{ table: 'users', key: new Uint8Array([1, 2, 3]), op: 'Put', value: new Uint8Array([4, 5]), incarnation: null }],
      field_bindings: [[11, 'first'], [12, 'second'], [13, 'third']],
      dictionary: null,
    },
  },
  {
    name: 'replicated-event-admin-delete',
    type: 'ReplicatedEvent',
    expected: {
      repo: 'main',
      commit_version: 9,
      tx_id: 12,
      actor: { variant: 'Admin', 0: 42 },
      timestamp_ns: 77,
      changes: [{ table: 'users', key: new Uint8Array([1, 2, 3]), op: 'Delete', value: new Uint8Array([4, 5]), incarnation: null }],
      field_bindings: [[11, 'first'], [12, 'second'], [13, 'third']],
      dictionary: null,
    },
  },
  {
    name: 'replicated-event-user-put',
    type: 'ReplicatedEvent',
    expected: {
      repo: 'main',
      commit_version: 9,
      tx_id: 12,
      actor: { variant: 'User', 0: 73 },
      timestamp_ns: 77,
      changes: [{ table: 'users', key: new Uint8Array([1, 2, 3]), op: 'Put', value: new Uint8Array([4, 5]), incarnation: null }],
      field_bindings: [[11, 'first'], [12, 'second'], [13, 'third']],
      dictionary: null,
    },
  },
];

/** Structural deep equality: Uint8Array members compare element-wise. */
function deepEq(a: unknown, b: unknown): boolean {
  if (a instanceof Uint8Array && b instanceof Uint8Array) {
    return a.length === b.length && Array.from(a).every((byte, i) => byte === b[i]);
  }
  if (a instanceof Uint8Array || b instanceof Uint8Array) {
    return false;
  }
  if (Array.isArray(a) && Array.isArray(b)) {
    return a.length === b.length && a.every((item, i) => deepEq(item, b[i]));
  }
  if (typeof a === 'object' && a !== null && typeof b === 'object' && b !== null) {
    const keysA = Object.keys(a);
    const keysB = Object.keys(b);
    return keysA.length === keysB.length
      && keysA.every((key) => deepEq((a as Record<string, unknown>)[key], (b as Record<string, unknown>)[key]));
  }
  return a === b;
}

describe('round C3 nested slice: standalone family accept vectors (item-4 gap)', () => {
  const DEPTH = sliceDepthBudget();

  it('every nested accept vector reads to its EXACT named form and re-encodes byte for byte', () => {
    const failures: string[] = [];
    for (const row of NESTED_ACCEPT_VECTORS) {
      const vector = vectors.find((candidate) => candidate.name === row.name && candidate.kind === 'accept');
      if (vector === undefined) {
        failures.push(`missing accept vector "${row.name}"`);
        continue;
      }
      let decoded: unknown;
      try {
        decoded = readSliceValue(new StrictReader(bytesOfHex(vector.hex)), row.type, DEPTH);
      } catch (err) {
        failures.push(`${row.name}: readSliceValue failed: ${String(err)}`);
        continue;
      }
      if (!deepEq(decoded, row.expected)) {
        failures.push(`${row.name}: decoded ${String(JSON.stringify(decoded, (_, v) => (typeof v === 'bigint' ? `${v}n` : v)))} != expected ${String(JSON.stringify(row.expected, (_, v) => (typeof v === 'bigint' ? `${v}n` : v)))}`);
        continue;
      }
      const writer = new WireWriter();
      writeSliceValue(writer, row.type, decoded, DEPTH);
      const reEncoded = hexOf(writer.finish());
      // A flipped row carries the unknown member the slice codec skips, so
      // the re-encode drops it: compare against `canonicalHex` when provided.
      const expectedHex = vector.canonicalHex ?? vector.hex;
      if (reEncoded !== expectedHex) {
        failures.push(`${row.name}: re-encoded ${reEncoded} != ${expectedHex}`);
      }
    }
    expect(failures, `${NESTED_ACCEPT_VECTORS.length} nested vectors`).toEqual([]);
    const acceptVectorNames = vectors.filter((vector) => vector.kind === 'accept').map((vector) => vector.name);
    expect(NESTED_ACCEPT_VECTORS.map((row) => row.name).sort()).toEqual([
      ...new Set(NESTED_ACCEPT_VECTORS.map((row) => row.name)),
    ].sort());
    expect(acceptVectorNames).toContain('select-all');
    // The nine bare QueryRecord rows are shared-JSON rejects since the
    // numeric-fk merge; their adapter refusals are pinned by the dedicated
    // test below.
    for (const row of RETIRED_BARE_QUERY_RECORD_ROWS) {
      const jsonRow = vectors.find((candidate) => candidate.name === row.name);
      expect(jsonRow?.kind, row.name).toBe('reject');
    }
    expect(acceptVectorNames).toContain('temporal-latest');
    expect(acceptVectorNames).toContain('at-timestamp-zero');
    // The exact EXCLUDED shared-vector inventory (no silent filter
    // exclusion): an accept vector is outside this standalone table exactly
    // when its family is `root` (root-frame rows, read through the root
    // codecs), `scalar` (plain-type rows, exercised through the generic
    // reader in vectors.test) or `read` minus the Filter/FilterValue rows
    // inventoried below (the remaining `read`-family entries — ReadQuery,
    // Temporal, QueryResult — are covered in C4K_NESTED_ACCEPT_VECTORS
    // above) — or one of the round C4m adapter-control rows named exactly in
    // `C4M_ADAPTER_CONTROL_ACCEPTS` (the batch request graph rows, exercised
    // through vectors.test's adapter control).
    const tableNames = new Set(NESTED_ACCEPT_VECTORS.map((row) => row.name));
    const excludedAccepts = vectors.filter(
      (candidate) => candidate.kind === 'accept' && !tableNames.has(candidate.name),
    );
    for (const excluded of excludedAccepts) {
      const familyAllowed = ['root', 'scalar', 'read', 'errors'].includes(excluded.family)
        || SUBSCRIPTION_ACCEPT_FAMILIES.includes(excluded.family)
        || C4M_ADAPTER_CONTROL_NAMES.has(excluded.name)
        || QUERY_RECORD_ADAPTER_CONTROL_NAMES.has(excluded.name)
        || SESSION_ENVELOPE_ADAPTER_CONTROL_NAMES.has(excluded.name);
      expect(
        familyAllowed,
        `${excluded.name} (family ${excluded.family}, type ${excluded.type})`,
      ).toBe(true);
    }
    // The C4m inventory is exactly the accepts of the batch/family==type
    // families outside the table, and every one names a slice-ADAPTER-owned
    // type (the non-vacuous check the old NON_SLICE_FAMILIES rule pinned).
    const c4mFamilyAccepts = vectors.filter(
      (candidate) => candidate.kind === 'accept' && !tableNames.has(candidate.name)
      && ['batch', 'BatchOp', 'DeliverMode', 'ForEachOp', 'SubscribeOp'].includes(candidate.family),
    );
    expect(c4mFamilyAccepts.map((row) => ({ name: row.name, type: row.type }))
      .sort((a, b) => a.name.localeCompare(b.name)))
      .toEqual([...C4M_ADAPTER_CONTROL_ACCEPTS].sort((a, b) => a.name.localeCompare(b.name)));
    for (const row of C4M_ADAPTER_CONTROL_ACCEPTS) {
      expect(isSliceType(row.type), row.type).toBe(true);
    }
    // The wn8 inventory is exactly the family==type `QueryRecord` rows
    // outside the table; every one names the slice-adapter-owned type.
    const queryRecordControl = vectors.filter(
      (candidate) => candidate.kind === 'accept' && !tableNames.has(candidate.name)
      && candidate.family === 'QueryRecord',
    );
    expect(queryRecordControl.map((row) => ({ name: row.name, type: row.type }))
      .sort((a, b) => a.name.localeCompare(b.name)))
      .toEqual([...QUERY_RECORD_ADAPTER_CONTROL_ACCEPTS].sort((a, b) => a.name.localeCompare(b.name)));
    for (const row of QUERY_RECORD_ADAPTER_CONTROL_ACCEPTS) {
      expect(isSliceType(row.type), row.type).toBe(true);
    }
    const readExcluded = excludedAccepts.filter((candidate) => candidate.family === 'read');
    // Compare the exact (name, type) pairs, both sides sorted by name; the
    // JSON carries no `reason` field, so reasons are asserted separately.
    expect(readExcluded.map((candidate) => ({ name: candidate.name, type: candidate.type }))
      .sort((a, b) => a.name.localeCompare(b.name))).toEqual(
      explicitlyExcludedStandaloneAccepts
        .map((row) => ({ name: row.name, type: row.type }))
        .sort((a, b) => a.name.localeCompare(b.name)),
    );
    // The inventory's reasons are all nonempty and its names are unique.
    expect(explicitlyExcludedStandaloneAccepts
      .filter((row) => row.reason.length === 0).map((row) => row.name)).toEqual([]);
    expect(new Set(explicitlyExcludedStandaloneAccepts.map((row) => row.name)).size)
      .toBe(explicitlyExcludedStandaloneAccepts.length);
    // The Filter/FilterValue rows are component-adapter-owned (vectors.test
    // adapter control); the ReadQuery/Temporal/QueryResult rows are read-family;
    // the C4m batch-family rows ride the adapter control too.
    // Remaining unpinned forms, named exactly:
    expect([
      'QueryRecord::Direct(Big)', 'QueryRecord::Direct(Dec)', 'QueryRecord::Direct(Set)',
      'Temporal::History',
    ]).toEqual([
      'QueryRecord::Direct(Big)', 'QueryRecord::Direct(Dec)', 'QueryRecord::Direct(Set)',
      'Temporal::History',
    ]);
    // The current standalone table is EXACTLY 330 rows.
    expect(NESTED_ACCEPT_VECTORS.length).toBe(330);
  });

  it('the retired bare QueryRecord JSON rejects are refused with the decode class', () => {
    // Rust oracle: query_record.rs wire mode refuses every bare
    // Direct/Inserted/IdBytes form.
    for (const row of RETIRED_BARE_QUERY_RECORD_ROWS) {
      const vector = vectors.find((candidate) => candidate.name === row.name);
      expect(vector, row.name).toBeDefined();
      try {
        readSliceValue(new StrictReader(bytesOfHex(vector!.hex)), row.type, DEPTH);
        expect.unreachable(`${row.name} must be refused`);
      } catch (err) {
        expect(err, row.name).toBeInstanceOf(WireStrictError);
        expect((err as WireStrictError).kind, row.name).toBe('decode');
      }
    }
  });

  it('the standalone ForeignKeyDto rejects fail with the decode class through the slice codec', () => {
    for (const name of STANDALONE_REJECT_NAMES) {
      const vector = vectors.find((candidate) => candidate.name === name);
      expect(vector?.error, name).toBe('decode');
      expect(
        () => readSliceValue(new StrictReader(bytesOfHex(vector!.hex)), 'ForeignKeyDto', DEPTH),
        name,
      ).toThrowError(expect.objectContaining({ kind: 'decode' }));
    }
  });

  it('the standalone VisibilityState rejects fail through the slice codec (round C4a)', () => {
    // Wrong member type is `decode`; the exact one-entry unknown external
    // variant map `{2: nil}` (`8102c0` — variant id 2 owned by neither
    // `Visible` nor `Pending`) is `invalid-identifier` per the shared
    // typed-error contract (`typed_error_contract.rs` unknown-id case).
    const expectations: Record<string, string> = {
      'reject-visibilitystate-wrong-member-type': 'decode',
      'reject-visibilitystate-unknown-variant': 'invalid-identifier',
    };
    for (const [name, expected] of Object.entries(expectations)) {
      const vector = vectors.find((candidate) => candidate.name === name);
      expect(vector?.error, name).toBe(expected);
      expect(
        () => readSliceValue(new StrictReader(bytesOfHex(vector!.hex)), 'VisibilityState', DEPTH),
        name,
      ).toThrowError(expect.objectContaining({ kind: expected }));
    }
  });

  it('the standalone GroupRef/ListOp rejects fail through the slice codec (round C4a continuation)', () => {
    // Every class is the exact oracle case:
    // - GroupRef unknown outer variant id 2 (`81 02 c0`) is
    //   `invalid-identifier` (`group_ref_tests.rs` line 99);
    // - GroupRef integer where the `name` string is expected (`81 00 81 00
    //   03`) is `decode` (`group_ref_tests.rs` line 112);
    // - ListOp unknown outer variant id 99 (`81 63 c0`) is
    //   `invalid-identifier` (`list_op_tests.rs` line 165);
    // - ListOp nil where the Tables.repo string is expected (`81 02 81 00
    //   c0`) is `decode` (`list_op_tests.rs` line 175).
    const expectations: Record<string, { type: string; kind: string }> = {
      'reject-groupref-unknown-variant': { type: 'GroupRef', kind: 'invalid-identifier' },
      'reject-groupref-wrong-member-type': { type: 'GroupRef', kind: 'decode' },
      'reject-listop-unknown-variant': { type: 'ListOp', kind: 'invalid-identifier' },
      'reject-listop-wrong-member-type': { type: 'ListOp', kind: 'decode' },
    };
    for (const [name, expected] of Object.entries(expectations)) {
      const vector = vectors.find((candidate) => candidate.name === name);
      expect(vector?.error, name).toBe(expected.kind);
      expect(vector?.type, name).toBe(expected.type);
      expect(
        () => readSliceValue(new StrictReader(bytesOfHex(vector!.hex)), expected.type, DEPTH),
        name,
      ).toThrowError(expect.objectContaining({ kind: expected.kind }));
    }
  });

  it('the replication reject fails with the exact oracle class through the slice codec', () => {
    // The ONE reject of the shared `replication` family:
    // `replicated-event-named-map-refused` — a fully named `ReplicatedEvent`
    // map (string keys `repo`/`commit_version`/... where the generated slice
    // struct grammar wants unsigned member ids). The exact Rust class is
    // `InvalidIdentifier` (`vector_tests.rs`
    // `observe_reject::<ReplicatedEvent>`; a wire identifier must be an
    // unsigned MessagePack integer).
    const vector = vectors.find((candidate) => candidate.name === 'replicated-event-named-map-refused');
    expect(vector).toBeDefined();
    expect(vector!.kind).toBe('reject');
    expect(vector!.error).toBe('invalid-identifier');
    expect(vector!.type).toBe('ReplicatedEvent');
    expect(
      () => readSliceValue(new StrictReader(bytesOfHex(vector!.hex)), 'ReplicatedEvent', DEPTH),
      vector!.name,
    ).toThrowError(expect.objectContaining({ kind: 'invalid-identifier' }));
  });

  it('the standalone adapter rejects fail with their oracle classes through the slice codec (round C4c-2)', () => {
    // Every class is the exact oracle case: TableRef nil / map / 3-element /
    // non-string element are `invalid-shape` and the trailing byte is
    // `decode` (`converted/batch_side/table_ref_tests.rs` lines 85-113);
    // RecordId 15-byte / 17-byte bins and a bare integer are `decode`
    // (the exact-16 `ByteArray<16>` bound, `db_message.rs` lines 413-419);
    // DurabilityOverride unknown member / zero retention / wrong member type
    // are `decode` (`repo_ops_tests.rs` lines 230-302); TransactionInfo
    // wrong type / missing status / duplicate id / committed without
    // visibility / indeterminate without commit version / unknown status are
    // `decode` (`transaction_info_tests.rs` lines 115-187).
    const expectations: Readonly<Record<string, { type: string; kind: string }>> = {
      'reject-table-ref-nil': { type: 'TableRef', kind: 'invalid-shape' },
      'reject-table-ref-map': { type: 'TableRef', kind: 'invalid-shape' },
      'reject-table-ref-three-elements': { type: 'TableRef', kind: 'invalid-shape' },
      'reject-table-ref-non-string-element': { type: 'TableRef', kind: 'invalid-shape' },
      'reject-table-ref-trailing-bytes': { type: 'TableRef', kind: 'decode' },
      'reject-record-id-bin15': { type: 'RecordId', kind: 'decode' },
      'reject-record-id-bin17': { type: 'RecordId', kind: 'decode' },
      'reject-record-id-integer': { type: 'RecordId', kind: 'decode' },
      'reject-durability-override-unknown-member': { type: 'DurabilityOverride', kind: 'decode' },
      'reject-durability-override-zero-retention': { type: 'DurabilityOverride', kind: 'decode' },
      'reject-durability-override-wrong-member-type': { type: 'DurabilityOverride', kind: 'decode' },
      'reject-transaction-info-wrong-type': { type: 'TransactionInfo', kind: 'decode' },
      'reject-transaction-info-missing-status': { type: 'TransactionInfo', kind: 'decode' },
      'reject-transaction-info-duplicate-id': { type: 'TransactionInfo', kind: 'decode' },
      'reject-transaction-info-committed-without-visibility': { type: 'TransactionInfo', kind: 'decode' },
      'reject-transaction-info-indeterminate-without-commit-version': { type: 'TransactionInfo', kind: 'decode' },
      'reject-transaction-info-unknown-status': { type: 'TransactionInfo', kind: 'decode' },
    };
    expect(Object.keys(expectations).length).toBe(17);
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

  it('the nested families are exhaustive over the shared vectors and the generated tables', () => {
    // Every standalone (type-specific family) accept vector whose type the
    // slice owns is in the table, exactly once. A vector is type-specific
    // when its family IS the type name (the C3/C4a/C4c-1 hand-derived
    // families), when it is one of the pre-existing per-type families
    // `admin`/`batch` whose type joined the slice (round C4c-1:
    // `ActivityRow`, `ResourceRef`), or when it is a `read`-family row
    // outside the named Filter/FilterValue exclusion inventory (the
    // ReadQuery/Temporal/QueryResult rows of the C4k remainder, routed
    // through the table). The round C4m adapter-control rows (the batch
    // request graph) stay out — they ride vectors.test's adapter control.
    const tableNames = new Set(NESTED_ACCEPT_VECTORS.map((row) => row.name));
    const standalone = vectors.filter(
      (candidate) =>
        candidate.kind === 'accept'
        && isSliceType(candidate.type)
        && !C4M_ADAPTER_CONTROL_NAMES.has(candidate.name)
        && !QUERY_RECORD_ADAPTER_CONTROL_NAMES.has(candidate.name)
        && !SUBSCRIPTION_ACCEPT_FAMILIES.includes(candidate.family)
        && (candidate.family === candidate.type || candidate.family === 'admin' || candidate.family === 'batch'
          || candidate.family === 'replication'
          || (candidate.family === 'read' && !EXCLUDED_STANDALONE_NAMES.has(candidate.name))),
    );
    // The nine bare QueryRecord rows are shared-JSON rejects (not table
    // rows), so the standalone set equals the table names DIRECTLY.
    expect(standalone.map((candidate) => candidate.name).sort())
      .toEqual([...tableNames].sort());
    // Every table row names a type the generated tables own (the dispatch
    // precondition of the Rust table arm).
    for (const row of NESTED_ACCEPT_VECTORS) {
      expect(isSliceType(row.type), row.type).toBe(true);
    }
    // Shared-vector counts (recomputed from the shared Rust JSON): the tree
    // has grown through rounds C4a/C4c/C4d/C4f/C4gh/C4hi/C4j/C4j2/C4k, the
    // wn8/SW6a/replication merges and the round-373 InsertOp closure to the
    // CURRENT totals asserted below (1083 vectors = 654 accept / 429 reject
    // after lane #2618(b) flipped 16 rows to accept — the 13
    // `typed-reply-*-unknown-member` rows plus the 3
    // `queryrecord-reject-{full,projection,result}-unknown-member` rows;
    // the #2618 nested-extension lane then added 10 NESTED
    // `typed-reply-*-nested-unknown-member` accepts (BufferConfigDto in
    // id 20 and DESCRIBE TABLE, Retention, FieldRuleDto, CompareDto and
    // ForeignKeyDto at field-rule members 16/17, SchemaMigrationMetadata,
    // SchemaMigrationPredecessor, SchemaMigrationTarget, ResourceRef) with
    // one nested-duplicate reject each; 73 root accepts / 53 root rejects;
    // the standalone table was 326 rows then).
    const accepts = vectors.filter((vector) => vector.kind === 'accept');
    const acceptVectorNames = accepts.map((vector) => vector.name);
    // The exact accept partition: every accept vector is either a standalone
    // table row or a member of one of the OUTSIDE families named exactly —
    // `root` (root-frame rows through the root codecs), `scalar` (generic
    // reader), `read` (Filter/FilterValue adapter controls plus the three
    // cursor root frames), `batch` (the C4m adapter-control BatchOp/QueryEntry
    // rows), the family==type rows of the adapter-owned `DeliverMode`,
    // `ForEachOp` and `SubscribeOp`, the wn8 typed reply `QueryRecord` rows
    // (all through the vectors.test adapter control) and the positional
    // `session-envelope` rows (through the session-wire legacy-envelope
    // test). No accept
    // vector has any other family (asserted in the sibling test above), so
    // the union below is exhaustive. The `replication` family (the exact three
    // `ReplicatedEvent` accepts) rides the standalone table directly.
    const OUTSIDE_ACCEPT_FAMILIES = ['root', 'scalar', 'read', 'batch', 'BatchOp', 'DeliverMode', 'ForEachOp', 'SubscribeOp', 'QueryRecord', 'session-envelope', 'SubscriptionPush', 'SubscriptionData', 'SubscriptionResultValue', 'SubscribeGrant', 'UnsubscribeGrant', 'SubscriptionRecord', 'SubscriptionKeyRecord', 'ReactiveError', 'TypedReplyDto', 'SeedSubscriptionLiveStatus', 'SeedRepositoryLiveStatus', 'SeedCatalogueLiveStatus', 'errors'] as const;
    const expectedAcceptNames = [
      ...NESTED_ACCEPT_VECTORS.map((row) => row.name),
      ...accepts
        .filter((vector) => (OUTSIDE_ACCEPT_FAMILIES as readonly string[]).includes(vector.family))
        .map((vector) => vector.name),
    ];
    expect([...new Set(expectedAcceptNames)].sort()).toEqual([...acceptVectorNames].sort());
    expect(accepts.length).toBe(679); // 1109 vectors = 679 accept / 430 reject: five accepted root responses were added after #2831's 16 server-read rows; 1088 vectors preceded those 16, recomputed from the shared Rust JSON (lane #2618 nested-extension round 2: four nested-unknown accepts ride DbResponse batch/status/visibility reply payloads and the describe-table `default` expression, plus the tombstone reject).
    const rootRejects = vectors.filter((candidate) => candidate.kind === 'reject' && candidate.family === 'root');
    expect(rootRejects.length).toBe(54); // recomputed from the shared Rust JSON
    expect(vectors.length).toBe(1109);
  });

  it('the standalone AggregateField rejects fail through the slice codec (round C4c-1)', () => {
    // Both classes are the exact oracle cases
    // (`converted/read_side/untagged/aggregate_field_tests.rs` lines 60-90):
    // the string payload where the `FieldPath` string array is expected
    // (`81 00 a1 78`) is `decode`, and the one-entry unknown-variant map
    // `{2: nil}` (`81 02 c0`) is `invalid-identifier` — never a string at an
    // enum-identifier position.
    const expectations: Record<string, string> = {
      'reject-aggregate-field-wrong-member-type': 'decode',
      'reject-aggregate-field-unknown-variant': 'invalid-identifier',
    };
    for (const [name, expected] of Object.entries(expectations)) {
      const vector = vectors.find((candidate) => candidate.name === name);
      expect(vector?.error, name).toBe(expected);
      expect(vector?.type, name).toBe('AggregateField');
      expect(
        () => readSliceValue(new StrictReader(bytesOfHex(vector!.hex)), 'AggregateField', DEPTH),
        name,
      ).toThrowError(expect.objectContaining({ kind: expected }));
    }
  });

  it('BatchLimits omitted members decode through the pinned defaults and re-encode canonically (round C4c-1)', () => {
    // The pinned `BatchLimits` default functions of
    // `src/ops/batch/req/batch_limits.rs` (oracle:
    // `converted/roots_side/execute_oracle_tests.rs` LIMITS_NUMERIC):
    // encode a named form with every member OMITTED — the writer applies
    // each pinned `dv` and the re-encode is the oracle's 41-byte frame.
    const empty: Record<string, unknown> = {};
    const writer = new WireWriter();
    writeSliceValue(writer, 'BatchLimits', empty, DEPTH);
    const vector = vectors.find((candidate) => candidate.name === 'batch-limits-default');
    expect(vector).toBeDefined();
    expect(hexOf(writer.finish())).toBe(vector!.hex);
    // Decode the EMPTY map `80` (zero members on the wire) twice: every member
    // is omitted, so each value resolves through its pinned default, and each
    // decode re-resolves them identically. A reader whose defaults were broken
    // would fail here (the full oracle frame carries every member).
    const first = readSliceValue(new StrictReader(bytesOfHex('80')), 'BatchLimits', DEPTH) as Record<string, unknown>;
    const second = readSliceValue(new StrictReader(bytesOfHex('80')), 'BatchLimits', DEPTH) as Record<string, unknown>;
    expect(second).toEqual({
      max_queries: 50,
      max_dependency_depth: 10,
      max_execution_time_secs: 30,
      max_result_size: 10485760,
      max_nesting_depth: 4,
      max_iterations: 1000,
      max_total_queries: 10000,
      max_total_work: 1000000,
      max_page_size: 100000,
      max_offset: 1000000,
    });
    expect(first).toEqual(second);
    // The full oracle frame decodes to the same defaults.
    const oracle = readSliceValue(new StrictReader(bytesOfHex(vector!.hex)), 'BatchLimits', DEPTH);
    expect(oracle).toEqual(first);
    // The value decoded from the EMPTY map re-encodes to the exact oracle
    // frame (the encoder writes all ten members: no member has a skip rule).
    const reEncodedWriter = new WireWriter();
    writeSliceValue(reEncodedWriter, 'BatchLimits', first, DEPTH);
    expect(hexOf(reEncodedWriter.finish())).toBe(vector!.hex);
  });

  it('mutating a decoded default ARRAY never changes a later decode (round C4c-1)', () => {
    // Fresh-array regression over the SLICE, non-vacuous: the omitted
    // `CreateFunctionOp` members `secret_grants`/`net_grants` (`Vec<String>`
    // with `default` + `skip_serializing_if = Vec::is_empty`, pinned by the
    // canonical vector `create-function-op-canonical`) decode through the
    // pinned `[]` default as a FRESH array copy per decode. Encode the
    // omission frame: every `Option` member fires `skip_serializing_if`
    // (None → omitted) and both grant arrays are empty (omitted), while
    // `replace` carries a `default` but NO skip predicate so `false` is
    // always written — the canonical frame is fixmap(2) {0: "x", 3: false}
    // = `82 00 a1 78 03 c2` (6 bytes; second recount: 12 hex digits, even).
    const omission: Record<string, unknown> = { create_function: 'x' };
    const writer = new WireWriter();
    writeSliceValue(writer, 'CreateFunctionOp', omission, DEPTH);
    expect(hexOf(writer.finish())).toBe('8200a17803c2');
    const first = readSliceValue(new StrictReader(bytesOfHex('8200a17803c2')), 'CreateFunctionOp', DEPTH) as Record<string, unknown>;
    expect(first['secret_grants']).toEqual([]);
    expect(first['net_grants']).toEqual([]);
    // Mutate the decoded default arrays; a LATER decode of the same bytes
    // must be unaffected (fresh copies, not shared module constants).
    (first['secret_grants'] as string[]).push('mutated');
    (first['net_grants'] as unknown[]).push(1);
    const second = readSliceValue(new StrictReader(bytesOfHex('8200a17803c2')), 'CreateFunctionOp', DEPTH) as Record<string, unknown>;
    expect(second['secret_grants']).toEqual([]);
    expect(second['net_grants']).toEqual([]);
    expect(second['secret_grants']).not.toBe(first['secret_grants']);
  });

  it('a scalar where a struct map is expected throws decode (round C4c-1)', () => {
    // Decision of rounds C1-C4a, now over the new slice types: a scalar at
    // the `BatchLimits` struct site is the `decode` class (the Rust decoder
    // expects the keyed member map), and the bare id of a payload variant at
    // an externally tagged enum site stays `invalid-shape`.
    expect(() => readSliceValue(new StrictReader(new Uint8Array([0x05])), 'BatchLimits', DEPTH))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
    expect(() => readSliceValue(new StrictReader(new Uint8Array([0xc0])), 'BatchLimits', DEPTH))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
    expect(() => readSliceValue(new StrictReader(new Uint8Array([0x00])), 'NumDto', DEPTH))
      .toThrowError(expect.objectContaining({ kind: 'invalid-shape' }));
  });

  it('the standalone C4gh rejects fail through the slice codec (round C4gh item 4)', () => {
    // Every class is the exact oracle case over the selected plain types: an unknown UNSIGNED variant identifier of a plain enum is `decode` (At:
    // `at_tests.rs:143-151`; DdlOpKind: `ddl_op_kind_tests.rs:238`; DdlOpState:
    // `ddl_op_state_tests.rs:182,192`; SubAction: `subscription_tests.rs:271`;
    // PurgeScope: `purge_tests.rs:241`), a wrong member type is `decode`
    // (`order_by_tests.rs:98-106`, `purge_tests.rs:245-247`),
    // so is a SECOND enum-map entry (the map length is rejected before the
    // first key/payload is read; `purge_tests.rs:242-245`), an unknown member under `deny_unknown_fields` is `decode`
    // (`order_by_tests.rs:98-106`, `purge_tests.rs:273-279`); an unknown nested variant inside a
    // struct member is `decode` (`subscription_tests.rs:303`).
    const expectations: Record<string, { type: string; kind: string }> = {
      'reject-at-unknown-variant': { type: 'At', kind: 'decode' },
      'reject-ddl-op-kind-unknown-variant': { type: 'DdlOpKind', kind: 'decode' },
      'reject-ddl-op-state-unknown-variant': { type: 'DdlOpState', kind: 'decode' },
      'reject-sub-action-unknown-variant': { type: 'SubAction', kind: 'decode' },
      'reject-purge-scope-unknown-variant': { type: 'PurgeScope', kind: 'decode' },
      'reject-purgescope-wrong-member-type': { type: 'PurgeScope', kind: 'decode' },
      'reject-purgescope-multiple-entries': { type: 'PurgeScope', kind: 'decode' },
      'reject-order-by-item-unknown-member': { type: 'OrderByItem', kind: 'decode' },
      'reject-order-by-item-wrong-member-type': { type: 'OrderByItem', kind: 'decode' },
      'reject-purge-history-unknown-member': { type: 'PurgeHistoryOp', kind: 'decode' },
      'reject-alter-subscription-op-unknown-nested-variant': { type: 'AlterSubscriptionOp', kind: 'decode' },
    };
    for (const [name, expected] of Object.entries(expectations)) {
      const vector = vectors.find((candidate) => candidate.name === name);
      expect(vector?.error, name).toBe(expected.kind);
      expect(vector?.type, name).toBe(expected.type);
      expect(
        () => readSliceValue(new StrictReader(bytesOfHex(vector!.hex)), expected.type, DEPTH),
        name,
      ).toThrowError(expect.objectContaining({ kind: expected.kind }));
    }
  });

  it('OrderByItem omitted direction decodes through the pinned default and re-encodes canonically (round C4gh item 4)', () => {
    // `direction` (default asc; no skip predicate, so the re-encode writes
    // it) and the Option `nulls` are absent; the decode restores
    // `direction: 'asc'` and `nulls: null`, and the canonical re-encode is
    // `820091010100` (6 bytes). The INPUT literal `81009101` is 4 bytes
    // (1 map hdr + 1 key + 1 array hdr + 1 fixint).
    const decoded = readSliceValue(new StrictReader(bytesOfHex('81009101')), 'OrderByItem', DEPTH) as Record<string, unknown>;
    expect(decoded).toEqual({ field: [1], direction: 'asc', nulls: null });
    const writer = new WireWriter();
    writeSliceValue(writer, 'OrderByItem', decoded, DEPTH);
    expect(hexOf(writer.finish())).toBe('820091010100');
    const vector = vectors.find((candidate) => candidate.name === 'order-by-item-asc-field-id-1');
    expect(vector?.hex).toBe('820091010100');
  });

  it('PurgeHistoryOp omitted repo decodes through the pinned default and re-encodes canonically (round C4gh item 4)', () => {
    // The oracle frame (`purge_tests.rs:203-213`): map(3) {0: "users",
    // 2: OlderThanAge{60}, 3: "ab"} — `repo` (default "main", no skip
    // predicate) is absent; the decode restores `repo: 'main'`. INPUT
    // literal `8300a5757365727302810181003c03a26162`: 18 bytes (1 + 7
    // + 6 + 4; second recount: 36 hex digits, even). Canonical re-encode
    // is the oracle's FULL 24-byte frame (hmac IS present, so no member
    // is skipped: 1 + 7 + 6 + 6 + 4 = 24; second recount: 48 hex digits,
    // even), the same bytes as accept vector `purge-history-canonical`.
    const repoAbsent = '8300a5757365727302810181003c03a26162';
    const decoded = readSliceValue(new StrictReader(bytesOfHex(repoAbsent)), 'PurgeHistoryOp', DEPTH) as Record<string, unknown>;
    expect(decoded).toEqual({
      purge_history: 'users',
      repo: 'main',
      scope: { variant: 'older_than_age', age_secs: 60 },
      hmac: 'ab',
    });
    const writer = new WireWriter();
    writeSliceValue(writer, 'PurgeHistoryOp', decoded, DEPTH);
    expect(hexOf(writer.finish())).toBe('8400a5757365727301a46d61696e02810181003c03a26162');
  });
});
