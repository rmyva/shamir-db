/**
 * Matrix-driven CREATE INDEX validation + wire-parity test (TS half of #998).
 *
 * Reads the SAME fixture file as the Rust test
 * (`crates/query/shamir-query-builder/tests/fixtures/create_index_matrix.json`),
 * drives `createIndex()` for each case, and asserts:
 *
 * - **accept** cases: `createIndex()` does NOT throw, and the lowered op —
 *   through the production numeric bridge, field names resolved to FNV-1a-64
 *   FieldIds by a test-local dictionary scope — encodes to the exact
 *   `wire_hex` captured in the fixture (the numeric `{15: payload}` BatchOp
 *   frame, byte-identical with the Rust numeric codec).
 * - **reject** cases: `createIndex()` throws synchronously, and the error
 *   message contains the `reason_contains` substring (case-insensitive).
 *
 * The fixture is the single source of truth for both toolchains — adding a case
 * there automatically extends both the Rust and TS test surfaces.
 *
 * Numeric members: the `fields`/`include` payload members are `Vec<IdPath>`
 * (arrays of numeric FieldIds) on the wire. The generated slice table still
 * types them `string-array`, so the frame encodes through the production
 * `writeStructPayload` with those two member rows retyped to the numeric
 * IdPath member; once the generated table is regenerated, the plain
 * `sliceCodec` BatchOp path alone can encode the frame.
 */

import { describe, it, expect } from 'vitest';
import { readFileSync } from 'node:fs';
import { resolve, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createIndex } from '../index.js';
import { lowerDbRequest } from '../../../support/wire-dict/adapters/impl/c4d/bridge/db-bridge.js';
import { structTable, type BridgeDictionary } from '../../../support/wire-dict/adapters/impl/c4d/bridge/lower-schema.js';
import { writeStructPayload } from '../../../support/wire-dict/root/payload.js';
import { sliceCodec } from '../../../support/wire-dict/adapters/slice-codec.js';
import type { RootStructField } from '../../../support/wire-dict/root/common.js';
import type { SliceCodec } from '../../../support/wire-dict/root/payload.js';
import { SLICE_DEPTH_BUDGET } from '../../../support/wire-dict/primitives/reader.js';
import { WireWriter } from '../../../support/wire-dict/primitives/writer.js';
import type { CreateIndexOp } from '../../../types/schema/ddl.js';
import type { WireValue } from '../../../types/write/write.js';

// ── Fixture loader ──────────────────────────────────────────────────

const __dirname = dirname(fileURLToPath(import.meta.url));
const FIXTURE_PATH = resolve(
  __dirname,
  // From src/core/builders/ddl/__tests__ up to crates/, then into the sibling query-group
  // shamir-query-builder crate. Seven levels of `..`.
  '../../../../../../..',
  'query',
  'shamir-query-builder',
  'tests',
  'fixtures',
  'create_index_matrix.json',
);

// ── Types (mirror the fixture schema) ───────────────────────────────

interface CaseInput {
  name: string;
  table: string;
  fields: string[][];
  unique?: boolean;
  sorted?: boolean;
  repo?: string;
  index_type?: string;
  fts_tokenizer?: string;
  fts_language?: string;
  functional_op?: string;
  functional_args?: WireValue[];
  vector_dim?: number;
  vector_metric?: string;
  vector_quantization?: string;
  include?: string[][];
  if_not_exists?: boolean;
}

interface AcceptCase {
  name: string;
  input: CaseInput;
  expect: 'accept';
  wire_hex: string;
}

interface RejectCase {
  name: string;
  input: CaseInput;
  expect: 'reject';
  reason_contains: string;
}

type MatrixCase = AcceptCase | RejectCase;

interface Fixture {
  _comment?: string;
  _key_order_note?: string;
  _value_notes?: unknown;
  _consumer_notes?: unknown;
  cases: MatrixCase[];
}

function loadFixture(): Fixture {
  const text = readFileSync(FIXTURE_PATH, 'utf8');
  return JSON.parse(text) as Fixture;
}

// ── Helpers ─────────────────────────────────────────────────────────

// ── Numeric FieldId resolution (the Rust fixture builder's rule) ────

/**
 * FNV-1a-64 over the UTF-8 bytes of the field name — the exact resolver the
 * Rust fixture generator uses (verified: `email` = 0x123467b419acbc07,
 * `age` = 0xe715b4190539215c, the two ids the fixture hex carries).
 */
function fnv1a64(name: string): bigint {
  let hash = 0xcbf29ce484222325n;
  for (const byte of Buffer.from(name, 'utf8')) {
    hash ^= BigInt(byte);
    hash = (hash * 0x100000001b3n) & 0xffffffffffffffffn;
  }
  return hash;
}

/** A delivered scope resolving every name to its FNV-1a-64 FieldId. */
class FnviScope implements BridgeDictionary {
  repo(): string {
    return 'main';
  }

  incarnation(): Uint8Array {
    return new Uint8Array(16);
  }

  field(name: string): bigint | undefined {
    return fnv1a64(name);
  }

  touch(names: readonly string[]): ReadonlyMap<string, bigint> {
    return new Map(names.map((name) => [name, fnv1a64(name)]));
  }
}

/** The synthetic member label for the numeric `Vec<IdPath>` members. */
const ID_PATH = 'c4d-parity:IdPath';

/** The generated table rows with `fields`/`include` retyped to the numeric
 * IdPath member (the Rust numeric codec: `Vec<IdPath>` of u64 field ids —
 * `create_index_op_tests.rs` pins `fields: [[1]]`); the regenerated
 * generated table will carry this natively and the frame can then encode
 * through the plain `sliceCodec` alone. */
function numericRows(): readonly RootStructField[] {
  const table = structTable('CreateIndexOp');
  if (table === undefined) throw new Error('CreateIndexOp has no generated struct table');
  return table.fields.map((field) => (field.wire === 'fields' || field.wire === 'include'
    ? { ...field, type: ID_PATH }
    : field));
}

/** The test codec: the published slice codec plus the IdPath member writer. */
function parityCodec(): SliceCodec {
  const base = sliceCodec();
  return {
    owns: (type: string) => type === ID_PATH || base.owns(type),
    read: base.read.bind(base),
    write: (writer, type, value, depth) => {
      if (type === ID_PATH) {
        const path = value as bigint[];
        writer.writeArrayHeader(path.length);
        for (const id of path) writer.writeUnsigned(id);
        return;
      }
      base.write(writer, type, value, depth);
    },
  };
}

/**
 * Lower one built op through the production bridge (field-name paths become
 * numeric FieldIds through the scope) and encode the numeric BatchOp frame
 * `{15: payload}` with the production writer machinery. Returns lowercase hex.
 */
function loweredFrameHex(op: unknown): string {
  const lowered = lowerDbRequest(
    {
      op: 'execute',
      query_version: 4,
      db: 'app',
      batch: { id: 1, queries: { a: op } },
    },
    { dictionary: new FnviScope() },
  ) as { batch: { queries: Record<string, { op: Record<string, unknown> }> } };
  const batchOp = lowered.batch.queries['0']?.op;
  if (batchOp === undefined) throw new Error('the lowered request carries no op at slot 0');
  const { variant: _variant, ...payload } = batchOp;
  const writer = new WireWriter();
  writer.writeMapHeader(1);
  writer.writeUnsigned(15); // create_index: the BatchOp declaration id
  writeStructPayload(writer, numericRows(), payload, parityCodec(), SLICE_DEPTH_BUDGET);
  return Buffer.from(writer.finish()).toString('hex');
}

/** Map a fixture CaseInput to the TS createIndex() call, return the wire op. */
function buildOp(input: CaseInput): CreateIndexOp {
  const opts: Record<string, unknown> = {};
  if (input.unique !== undefined) opts.unique = input.unique;
  if (input.sorted !== undefined) opts.sorted = input.sorted;
  if (input.repo !== undefined) opts.repo = input.repo;
  if (input.index_type !== undefined) opts.index_type = input.index_type;
  if (input.fts_tokenizer !== undefined) opts.fts_tokenizer = input.fts_tokenizer;
  if (input.fts_language !== undefined) opts.fts_language = input.fts_language;
  if (input.functional_op !== undefined) opts.functional_op = input.functional_op;
  if (input.functional_args !== undefined) opts.functional_args = input.functional_args;
  if (input.vector_dim !== undefined) opts.vector_dim = input.vector_dim;
  if (input.vector_metric !== undefined) opts.vector_metric = input.vector_metric;
  if (input.vector_quantization !== undefined)
    opts.vector_quantization = input.vector_quantization;
  if (input.include !== undefined) opts.include = input.include;
  if (input.if_not_exists !== undefined) opts.if_not_exists = input.if_not_exists;
  return createIndex(
    input.name,
    input.table,
    input.fields,
    Object.keys(opts).length > 0 ? opts : undefined,
  );
}

// ── Tests ───────────────────────────────────────────────────────────

describe('create_index_matrix (shared fixture)', () => {
  const fixture = loadFixture();
  const acceptCases = fixture.cases.filter(
    (c): c is AcceptCase => c.expect === 'accept',
  );
  const rejectCases = fixture.cases.filter(
    (c): c is RejectCase => c.expect === 'reject',
  );

  // ── Accept cases: build succeeds + wire hex matches ──────────────────

  describe('accept cases', () => {
    for (const c of acceptCases) {
      it(`${c.name}: builds + lowers to the numeric FieldIds + wire hex matches Rust fixture`, () => {
        const op = buildOp(c.input);
        const actualHex = loweredFrameHex(op);
        expect(actualHex).toBe(c.wire_hex);
      });
    }
  });

  // ── Reject cases: throws + reason_contains matches ───────────────────

  describe('reject cases', () => {
    for (const c of rejectCases) {
      it(`${c.name}: throws with reason containing "${c.reason_contains}"`, () => {
        expect(() => buildOp(c.input)).toThrow(
          expect.objectContaining({
            message: expect.stringMatching(
              new RegExp(escapeRegex(c.reason_contains), 'i'),
            ),
          }),
        );
      });
    }
  });

  // ── Completeness: one reject case per error variant ──────────────────
  //
  // A plain case-COUNT check (`rejectCases.length >= 12`) cannot actually
  // prove per-variant coverage: deleting the sole case for one Rust
  // CreateIndexBuildError variant would still pass at 12+ cases as long as
  // some OTHER variant had picked up a second case (exactly what #1004's
  // VectorDimRequired boundary-value pair did) — an `@oh` review caught the
  // Rust mirror of this exact gap. TS has no typed error enum to match
  // against (createIndex() just throws a plain Error), so this checks
  // coverage by CASE NAME instead — each of these canonical names is this
  // fixture's own established one-name-per-variant convention (see the
  // Rust-side `variant_tag` function in create_index_matrix.rs for the
  // authoritative variant list this must stay in sync with).

  it('has a reject case for every CreateIndexBuildError variant, by canonical name', () => {
    const rejectNames = new Set(rejectCases.map((c) => c.name));
    const expectedCanonicalNames = [
      'unique_and_sorted_rejected',
      'include_without_sorted_rejected',
      'sorted_multi_field_rejected',
      'empty_fields_rejected',
      'unique_unsupported_for_type_rejected',
      'sorted_unsupported_for_type_rejected',
      'vector_dim_required_rejected', // or vector_dim_zero_rejected — either proves VectorDimRequired
      'unknown_vector_metric_rejected',
      'vector_options_on_non_vector_rejected',
      'fts_options_on_non_fts_rejected',
      'functional_options_on_non_functional_rejected',
      'include_unsupported_for_type_rejected',
    ];
    for (const name of expectedCanonicalNames) {
      expect(rejectNames.has(name)).toBe(true);
    }
  });

  it('has at least 9 accept cases (6 original + 3 additional)', () => {
    expect(acceptCases.length).toBeGreaterThanOrEqual(9);
  });
});

/** Escape a string for use inside a RegExp (for reason_contains matching). */
function escapeRegex(s: string): string {
  return s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}
