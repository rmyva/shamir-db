/**
 * Acceptance item 4: the TypeScript side of the shared numeric wire vectors
 * (`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json`,
 * the SAME file the Rust `vector_tests.rs` asserts).
 *
 * Every accept vector is decoded through the generic `StrictReader.readValue()`
 * + `finish()` with integer map keys preserved as integers, then re-encoded
 * with `WireWriter.writeValue()` and compared byte for byte with the hex.
 *
 * Reject vectors of every family but `root` are contract-shaped for unit id 0
 * / payload id 1 (the shared contract of
 * `wire/codec/tests/derive/typed_error_contract.rs`) and run through
 * `readExternalEnum`. Root-family rejects are variant-specific (a member of a
 * concrete root variant), so they run through the typed root codecs — the
 * same decoders `root/__tests__/root.test.ts` exercises.
 *
 * All failures are collected into ONE assertion message.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { WireStrictError, type WireStrictErrorKind } from '../primitives/errors.js';
import { DB_REQUEST_IDS, DB_RESPONSE_IDS } from '../ids/generated/ids.gen.js';
import { decodeDbRequest } from '../root/request.js';
import { decodeDbResponse } from '../root/response.js';
import {
  isSliceAdapter,
  isSliceEnum,
  isSliceExtEnum,
  isSliceNewtype,
  isSliceStruct,
  readSliceValue,
  sliceDepthBudget,
} from '../root/nested.js';
import { getAdapter } from '../adapters/registry.js';
import { StrictReader, readExternalEnum, type ExternalEnumVariant, type WireValue } from '../primitives/reader.js';
import { WireWriter } from '../primitives/writer.js';

function decodeRootForReject(bytes: Uint8Array): Record<string, unknown> {
  return decodeDbRequest(bytes);
}

function decodeResponseForReject(bytes: Uint8Array): Record<string, unknown> {
  return decodeDbResponse(bytes);
}

/** One record of `numeric_vectors.json`. */
interface VectorRecord {
  readonly name: string;
  readonly family: string;
  readonly type: string;
  readonly kind: 'accept' | 'reject';
  readonly hex: string;
  readonly error?: string;
  /** Wire name of the sampled root variant (root-family accept vectors). */
  readonly variant?: string;
  /** True for the `{id: nil}` map form of a unit root variant. */
  readonly nilForm?: boolean;
}

const vectors = JSON.parse(readFileSync(new URL(
  '../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
), 'utf8')) as readonly VectorRecord[];

/** Parse a lowercase, space-free hex string into bytes; throws on malformed input. */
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

/** Lowercase hex dump with spaces, for assertion messages. */
function spaced(bytes: Uint8Array): string {
  return Array.from(bytes)
    .map((byte) => byte.toString(16).padStart(2, '0'))
    .join(' ');
}

/** Decode one accept vector through the generic reader and re-encode it. */
function reEncode(bytes: Uint8Array): Uint8Array {
  const reader = new StrictReader(bytes);
  const value: WireValue = reader.readValue();
  reader.finish();
  const writer = new WireWriter();
  writer.writeValue(value);
  return writer.finish();
}

/** The shared contract shape: unit variant id 0, payload variant id 1. */
const CONTRACT_VARIANTS: readonly ExternalEnumVariant<boolean>[] = [
  { id: 0, unit: true },
  // The shared contract's payload variant id 1 decodes a bool (FilterValue's
  // Bool variant), so the payload must be read type-specific via readBool():
  // a non-bool payload then fails with the typed `decode` kind, matching the
  // Rust `StrictIdsError::Decode` for the wrong-payload-type vector.
  { id: 1, unit: false, readPayload: (reader: StrictReader) => reader.readBool() },
];

const ERROR_KINDS: readonly WireStrictErrorKind[] = [
  'decode',
  'invalid-identifier',
  'multiple-entries',
  'invalid-shape',
  'positional-struct',
];

const accepts = vectors.filter((vector) => vector.kind === 'accept');
const rejects = vectors.filter((vector) => vector.kind === 'reject');

/** One entry of a generated root table (shape of the ids.gen.ts values). */
interface RootVariantEntry {
  readonly id: number;
  readonly unit: boolean;
  readonly rust: string;
}

/** The generated id tables of the two roots, by Rust type name. */
const ROOT_TABLES: Readonly<Record<string, Readonly<Record<string, RootVariantEntry>>>> = {
  DbRequest: DB_REQUEST_IDS,
  DbResponse: DB_RESPONSE_IDS,
};

describe('shared numeric vectors: fixture integrity', () => {
  it('loads the shared JSON and finds vectors on both sides', () => {
    expect(vectors.length).toBeGreaterThan(0);
    expect(accepts.length).toBeGreaterThan(0);
    // Rounds grammar (9), C4e (6) and C4d (7) rejects: 81 + 9 + 6 + 7 = 103;
    // round C4hi adds 19 (DeleteOp 2, CallOp 2, GroupBy 2, CreateRepoOp 3,
    // AlterRepoOp 2, SubscriptionSource 2, serde_bytes::ByteBuf 3) and round
    // C4f item 5 appends 16 (6 base58-member + 10 SelectExpr):
    // 103 + 19 + 16 = 138; round C4j appends 10 (4 SetOp, 5 UpdateOp, 1
    // SchemaMigrationStatusRequest) = 148; round C4j2 appends 15 (8
    // Pagination, 5 SelectItem, 2 CreateIndexOp: the unknown member and the
    // unknown `fts_tokenizer` of `create_index_op_rejects_unknown_tokenizer`)
    // = 163, plus the correction pass's appended
    // `reject-pagination-page-wrong-type-string` (the exact oracle frame
    // `81 01 a1 78` = Page {1: "x"}, a string where the `page_size` u64
    // member grammar wants an unsigned — `pagination_tests.rs`
    // `pagination_has_handwritten_typed_error_cases`,
    // `assert_error(&[0x81, 0x01, 0xa1, b'x'], Expected::Decode)`) = 164;
    // round C4k (task #2030) appends 2 FieldRuleDto rejects (the scalar
    // struct frames `c0`/`00`, both `decode`) = 166. The C4k remainder adds
    // five admin/root rejects (three undeclared DDL member ids, one
    // two-entry create_cursor root and one nil Record payload), taking 171
    // rejects; then the three top-level QueryRecord non-finite-f64 rejects
    // take the fixture total to 174. Round 373 (`InsertOp.on_conflict` wire
    // closure) appends 3 InsertOp rejects (unknown action id, wrong slot,
    // truncated) = 177.
    expect(rejects.map((vector) => vector.name).filter((name) => name.startsWith('queryrecord-reject-')).sort()).toEqual([
      'queryrecord-reject-infinity',
      'queryrecord-reject-nan',
      'queryrecord-reject-negative-infinity',
    ]);
    expect(rejects.length).toBe(177);
  });

  it('every vector name is unique', () => {
    const seen = new Set<string>();
    const duplicates: string[] = [];
    for (const vector of vectors) {
      if (seen.has(vector.name)) {
        duplicates.push(vector.name);
      }
      seen.add(vector.name);
    }
    expect(duplicates).toEqual([]);
  });

  it('every reject vector names a known error kind', () => {
    const unknown = rejects.filter((vector) => !ERROR_KINDS.includes(vector.error as WireStrictErrorKind));
    expect(unknown.map((vector) => `${vector.name}: ${String(vector.error)}`)).toEqual([]);
  });
});

describe('shared numeric vectors: accept vectors round trip byte for byte', () => {
  it('every accept vector re-encodes to exactly its hex', () => {
    const failures: string[] = [];
    for (const vector of accepts) {
      try {
        const bytes = bytesOfHex(vector.hex);
        const actual = hexOf(reEncode(bytes));
        if (vector.nilForm === true) {
          // `{id: nil}` map form of a unit root variant: the generic reader
          // and writer preserve the map STRUCTURALLY (they are not the Rust
          // typed root codec and do not canonicalize it), so the re-encode
          // must equal the original hex; the bare-id counterpart is checked
          // in the dedicated root assertion below.
          if (actual !== vector.hex) {
            failures.push(
              `${vector.name} (${vector.family}/${vector.type}): expected ${vector.hex}, re-encoded ${actual}`,
            );
          }
        } else if (actual !== vector.hex) {
          failures.push(
            `${vector.name} (${vector.family}/${vector.type}): expected ${vector.hex}, re-encoded ${actual}`,
          );
        }
      } catch (error) {
        failures.push(`${vector.name} (${vector.family}/${vector.type}): ${String(error)}`);
      }
    }
    expect(failures, `${accepts.length} accept vectors`).toEqual([]);
  });

  it('every adapter-owned accept vector decodes through its adapter and re-encodes byte for byte', () => {
    // The generic structural round trip above proves the BYTES; this control
    // proves the ADAPTER: the named form each adapter reads re-encodes, via
    // the SAME adapter, to exactly the shared hex (round C4c-2 item 5).
    // `serde_bytes::ByteBuf` rides the adapter family too (round C4hi): the
    // generated `SLICE_ADAPTERS` key is the Rust type's short name `ByteBuf`,
    // while the shared JSON spells the external serde_bytes path, so the
    // pre-existing accept vector `bytebuf-bin8-len2` (type
    // `serde_bytes::ByteBuf`) must be classified as adapter-owned here.
    const adapterAccepts = accepts.filter(
      (vector) => isSliceAdapter(vector.type) || vector.type === 'serde_bytes::ByteBuf',
    );
    expect(adapterAccepts.map((vector) => vector.name).sort()).toEqual([
      // Round C4hi: the raw-bin serde_bytes `ByteBuf` adapter vector,
      // APPENDED (round C4f cheap-union adapter names may append after it).
      'durability-override-empty',
      'durability-override-full',
      'durability-override-retention-u64max',
      // Round C4e: the Filter component is adapter-owned. The list is the 18
      // pre-existing component accept vectors (12 `FilterValue` + 6 `Filter`)
      // plus 8 new C4e vectors whose family is now `Filter`/`FilterValue`.
      'filter-and-or-not-is-null',
      'filter-between-ints',
      'filter-computed-lower-eq',
      'filter-contains-param',
      'filter-eq-string',
      'filter-fts-and-mode',
      'filter-in',
      'filter-is-null',
      'filter-like',
      'filter-not',
      'filter-or',
      'filter-value-array-null',
      'filter-value-binary',
      'filter-value-bool-true',
      'filter-value-compare',
      'filter-value-cond-is-null',
      'filter-value-expr-add',
      'filter-value-field-ref',
      'filter-value-float-1-5',
      'filter-value-fn-call-now',
      'filter-value-int-7',
      'filter-value-null',
      'filter-value-param',
      'filter-value-query-ref',
      'filter-value-string-x',
      'filter-vector-similarity',
      // Round C4d: the three hand-derived `ListActivityReq` goldens.
      'list-activity-scope-all-kind-all',
      'list-activity-with-options',
      'list-activity-without-options',
      // Round C4d: the shared `admin`-family goldens of the other two
      // request adapters.
      'list-shape-stats-req-with-limit',
      'list-shape-stats-req-without-limit',
      'record-id-bin16',
      'reset-shape-stats-req',
      'table-ref-main',
      'table-ref-pair',
      'transaction-info-committed-pending',
      'transaction-info-committed-visible',
      'transaction-info-indeterminate',
      'transaction-info-minimal',
      'transaction-info-populated',
      // Round C4hi: the raw-bin serde_bytes `ByteBuf` adapter vector,
      // APPENDED at the END (per append-only merge; later rounds may
      // append adapter names after it).
      'bytebuf-bin8-len2',
      // The four pre-existing `scalar` boundary vectors of the same
      // `serde_bytes::ByteBuf` type (bin8/bin16 length grid) are classified
      // adapter-owned by the same filter.
      'scalar-bin-len-0',
      'scalar-bin-len-1',
      'scalar-bin-len-255',
      'scalar-bin-len-256',
      // Round C4j: the two data-terminal adapters — the eight adapter-owned
      // accept vectors (6 QueryValue — the 4 pre-existing goldens plus the 2
      // appended C4j numeric vectors `query-value-bin-010203` and
      // `query-value-f64-1-5` — and the 2 pre-existing InsertedRecord
      // goldens the round makes TypeScript-owned), APPENDED at the END.
      'insertedrecord-map',
      'insertedrecord-scalar',
      'query-value-bin-010203',
      'query-value-f64-1-5',
      'query-value-int-one',
      'query-value-map-qty',
      'query-value-null',
      'query-value-str-k',
      // Round C4k: the four hand-derived `FieldRuleDto` goldens
      // (`field_rule_tests.rs` MINIMAL/SIMPLE/KEYSET_MIN/FULL_NUMERIC),
      // the `QueryRecord` goldens — the Direct passthrough slots, the
      // Inserted map (including the oracle-backed
      // `queryrecord-inserted-id-map-b-seven` `Inserted(Some(id))` vector)
      // and the bin `IdBytes` routing frame — APPENDED at the END.
      'field-rule-full',
      'field-rule-keyset-min',
      'field-rule-minimal',
      'field-rule-simple',
      'queryrecord-direct-int-seven',
      'queryrecord-direct-null',
      'queryrecord-direct-str-x',
      'queryrecord-direct-f64-two',
      'queryrecord-direct-list-null',
      'queryrecord-direct-map-a-one',
      'queryrecord-inserted-id-map-b-seven',
      'queryrecord-inserted-map-b-seven',
      'queryrecord-bin-idbytes',
      // Round C4l: shared ReplRequest and SchemaMigrationMetadata accept vectors
      // are adapter-owned and round-trip through the registered codecs.
      'repl-request-hello',
      'repl-request-hello-capabilities',
      'repl-request-pull-both-optionals',
      'repl-request-pull-capabilities',
      'repl-request-pull-integer-boundaries',
      'repl-request-pull-minimal',
      'repl-request-hello-proto-ver-max',
      'repl-request-pull-wait-ms',
      'schema-migration-metadata-canonical',
    ].sort());
    const failures: string[] = [];
    const budget = sliceDepthBudget();
    for (const vector of adapterAccepts) {
      try {
        // The JSON spells the external serde_bytes path; the registry (and
        // the generated family) key the adapter by the short Rust name.
        const adapter = getAdapter(vector.type === 'serde_bytes::ByteBuf' ? 'ByteBuf' : vector.type);
        const reader = new StrictReader(bytesOfHex(vector.hex));
        const decoded = adapter.read(reader, budget);
        reader.finish();
        const writer = new WireWriter();
        adapter.write(writer, decoded, budget);
        const actual = hexOf(writer.finish());
        if (actual !== vector.hex) {
          failures.push(`${vector.name}: adapter re-encoded ${actual} != ${vector.hex}`);
        }
      } catch (error) {
        failures.push(`${vector.name} (${vector.type}): ${String(error)}`);
      }
    }
    expect(failures, `${adapterAccepts.length} adapter accept vectors`).toEqual([]);
  });

  it('every root accept vector of a UNIT variant is exactly the bare id from the generated table', () => {
    const failures: string[] = [];
    for (const vector of accepts) {
      if (vector.family !== 'root' || vector.variant === undefined || vector.nilForm === true) {
        continue;
      }
      const table = ROOT_TABLES[vector.type];
      const entry = table?.[vector.variant];
      if (entry === undefined) {
        failures.push(`${vector.name}: variant ${vector.variant} missing from the generated ${vector.type} table`);
        continue;
      }
      if (!entry.unit) {
        continue;
      }
      const bare = entry.id.toString(16).padStart(2, '0');
      if (vector.hex !== bare) {
        failures.push(`${vector.name}: unit variant ${vector.variant} must be the bare id ${bare}, got ${vector.hex}`);
      }
    }
    expect(failures, 'root unit-variant bare-id vectors').toEqual([]);
  });

  it('integer map keys survive as integers and entries keep wire order', () => {
    // filter-eq-string = fixmap(1) {0: fixmap(1) {0: fixarray(1) ["x"], ...}}
    const vector = vectors.find((candidate) => candidate.name === 'filter-eq-string');
    expect(vector).toBeDefined();
    const reader = new StrictReader(bytesOfHex(vector!.hex));
    const value = reader.readValue();
    reader.finish();
    const outer = value as { entries: { key: unknown; value: unknown }[] };
    expect(typeof outer.entries[0]!.key).toBe('number');
    const inner = outer.entries[0]!.value as { entries: { key: unknown }[] };
    expect(typeof inner.entries[0]!.key).toBe('number');
  });
});

describe('shared numeric vectors: reject vectors throw the typed error', () => {
  /**
   * Root-family rejects are variant-specific (a member of a concrete root
   * variant), so they cannot all match the generic contract shape; they run
   * through the typed root codecs. Every other family keeps the contract
   * shape (unit id 0, payload id 1).
   */
  function observeReject(vector: VectorRecord): { kind?: WireStrictErrorKind; message?: string } {
    const bytes = bytesOfHex(vector.hex);
    try {
      if (vector.family === 'root' && vector.type === 'DbRequest') {
        decodeRootForReject(bytes);
      } else if (vector.family === 'root' && vector.type === 'DbResponse') {
        decodeResponseForReject(bytes);
      } else if (
        isSliceStruct(vector.type) ||
        isSliceEnum(vector.type) ||
        isSliceExtEnum(vector.type) ||
        isSliceNewtype(vector.type) ||
        // Round C4c-2: the adapter-owned standalone types ride the slice
        // codec too — `readSliceValue` dispatches them through the closed
        // adapter registry (and the trailing-bytes case through finish()).
        isSliceAdapter(vector.type) ||
        // Round C4hi: `serde_bytes::ByteBuf` rejects ride the slice codec
        // too — the JSON spells the external serde_bytes path while the
        // registry keys the adapter by the short Rust name `ByteBuf`, so
        // normalize before dispatching (same as the accept route).
        vector.type === 'serde_bytes::ByteBuf'
      ) {
        // Standalone nested type of the C3 slice: not contract-shaped, so it
        // runs through the slice codec that the nested tests exercise.
        const reader = new StrictReader(bytes);
        readSliceValue(
          reader,
          vector.type === 'serde_bytes::ByteBuf' ? 'ByteBuf' : vector.type,
          sliceDepthBudget(),
        );
        reader.finish();
      } else {
        const reader = new StrictReader(bytes);
        readExternalEnum(reader, CONTRACT_VARIANTS);
        reader.finish();
      }
      return {};
    } catch (error) {
      if (!(error instanceof WireStrictError)) {
        return { message: `expected WireStrictError, got ${String(error)}` };
      }
      return { kind: error.kind };
    }
  }

  it('every reject vector throws WireStrictError with the JSON error kind', () => {
    const failures: string[] = [];
    for (const vector of rejects) {
      const observed = observeReject(vector);
      if (observed.message !== undefined) {
        failures.push(`${vector.name}: ${observed.message}`);
      } else if (observed.kind === undefined) {
        failures.push(`${vector.name}: expected ${String(vector.error)}, decoded successfully`);
      } else if (observed.kind !== vector.error) {
        failures.push(`${vector.name}: expected kind ${String(vector.error)}, got ${observed.kind}`);
      }
    }
    expect(failures, `${rejects.length} reject vectors`).toEqual([]);
  });

  it('the thrown errors really are WireStrictError instances (spot check)', () => {
    const vector = rejects.find((candidate) => candidate.name === 'reject-trailing-bytes');
    expect(vector).toBeDefined();
    const reader = new StrictReader(bytesOfHex(vector!.hex));
    readExternalEnum(reader, CONTRACT_VARIANTS);
    expect(() => reader.finish()).toThrowError(WireStrictError);
    expect(spaced(bytesOfHex(vector!.hex))).toBe('00 ff');
  });
});
