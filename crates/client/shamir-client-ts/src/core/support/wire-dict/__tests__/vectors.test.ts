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
// Round SW6a: the typed readers of the numeric subscription path (lane 3,
// #2030) — the shared corpus dispatches its subscription families through
// them, byte for byte.
import { decodeGrant } from '../adapters/impl/c4k/subscription/grant.js';
import { decodeSubscriptionData } from '../adapters/impl/c4k/subscription/data.js';
import { decodePush } from '../adapters/impl/c4k/subscription/push.js';
import { readTypedReplyPayload } from '../adapters/impl/c4k/query-record.js';
import { readDVal } from '../adapters/impl/c4e/dval.js';
import { readCatalogueLiveStatus, readRepositoryLiveStatus, readSeedStatusReply } from '../adapters/impl/c4k/replies/seed-status-reply.js';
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
  /** Canonical re-encode of a lane #2618(b) flipped accept row whose `hex`
   * still carries the unknown member the TS client skips (the adapter
   * re-encode drops it); absent when the row is already canonical. */
  readonly canonicalHex?: string;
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
    // truncated) = 177. The wn8 merge appends the three typed-reply rejects
    // (reserved reply id 3, `invalid-identifier`, and the empty typed plan
    // payload, `decode`) plus the pre-ID-8 frame `8108c0` = 180. Task #454
    // implements reply ID 8, so the `8108c0` frame is re-classified `decode`
    // in the TS harness (stale JSON annotation; see the reject contract
    // below) — the COUNT is unchanged and the shared JSON is untouched.
    // The replication merge then appends exactly ONE reject: the named-map
    // `ReplicatedEvent` frame (string keys where the slice struct grammar
    // wants unsigned member ids), the exact Rust `InvalidIdentifier` class
    // of the oracle (`vector_tests.rs`
    // `observe_reject::<ReplicatedEvent>`) = 214. The numeric-fk merge then
    // appends the 24 QueryRecord rejects of the moved Rust oracle
    // (`read/tests/core/results/query_record_unit_tests.rs`: the full /
    // projection / result / raw / named-tag / direct-trailing /
    // duplicate-outer-entry families) plus the replication-frame rejects,
    // taking the fixture to its current size.
    expect(rejects.map((vector) => vector.name).filter((name) => name.startsWith('queryrecord-reject-')).sort()).toEqual([
      'queryrecord-reject-direct-trailing',
      'queryrecord-reject-duplicate-outer-entry',
      'queryrecord-reject-full-bin-non-map',
      'queryrecord-reject-full-bin-trailing',
      'queryrecord-reject-full-duplicate-member',
      'queryrecord-reject-full-named-slot',
      'queryrecord-reject-infinity',
      'queryrecord-reject-named-tag22',
      'queryrecord-reject-named-tag23',
      'queryrecord-reject-named-tag24',
      'queryrecord-reject-nan',
      'queryrecord-reject-negative-infinity',
      'queryrecord-reject-projection-duplicate-member',
      'queryrecord-reject-projection-scalar',
      'queryrecord-reject-raw-outer-bin',
      'queryrecord-reject-reserved-id-3',
      'queryrecord-reject-result-duplicate-member',
      'queryrecord-reject-result-map',
      'queryrecord-reject-result-trailing',
      'queryrecord-reject-tag22-raw-bin-value',
      'queryrecord-reject-tag23-bin-value',
      'queryrecord-reject-tag24-binary-map-row',
      'queryrecord-reject-typed-plan-empty-map',
      'queryrecord-reject-unknown-id-8',
    ]);
    // The shared Rust JSON now carries 419 rejects: the lane #2618(b)
    // reclassification flipped 16 rows to accept now — the 13
    // `typed-reply-*-unknown-member` rows plus the 3
    // `queryrecord-reject-{full,projection,result}-unknown-member` rows —
    // each re-encoded canonically with the unknown member dropped,
    // alongside the earlier reclassifications; the #2618 nested-extension
    // lane added one `typed-reply-*-nested-duplicate-member` reject beside
    // each of the 10 new NESTED `typed-reply-*-nested-unknown-member`
    // accept rows (BufferConfigDto in id 20 and DESCRIBE TABLE, Retention,
    // FieldRuleDto, CompareDto and ForeignKeyDto at field-rule members
    // 16/17, SchemaMigrationMetadata, SchemaMigrationPredecessor,
    // SchemaMigrationTarget, ResourceRef); the #2618 round-2 lane adds the
    // `reject-dbresponse-batch-tombstone-member6` reject (the tombstoned
    // `BatchResponse` member 6 stays refused inside a success reply).
    expect(rejects.length).toBe(430);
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
      // Regenerated from the shared JSON against the committed SLICE_ADAPTERS
      // table (round C4m adapter membership + the serde_bytes::ByteBuf spell +
      // `batch-request-minimal`, the three `DVal` rows and the nine
      // `WireFault` rows), plus the three lane #2618(b) flipped
      // `queryrecord-reject-*-unknown-member` rows (type `QueryRecord`;
      // canonical re-encode drops the skipped unknown member).
      'batch-op-cancel-cursor-admin',
      'batch-op-cancel-journal-hold',
      'batch-op-cancel-request',
      'batch-op-cancel-tx',
      'batch-op-create-db',
      'batch-op-drop-db',
      'batch-op-get-buffer-config',
      'batch-op-list-journal-holds',
      'batch-op-read-audit',
      'batch-op-read-log',
      'batch-op-server-metrics',
      'batch-request-minimal',
      'batch-response-minimal',
      'bytebuf-bin8-len2',
      'delivermode-batch',
      'delivermode-keys',
      'delivermode-records',
      'durability-override-empty',
      'durability-override-full',
      'durability-override-retention-u64max',
      'dval-executable-param-p',
      'dval-map-field1-int1',
      'dval-reflective-key-ext-plus2',
      'field-rule-full-numeric',
      'filter-and-or-not-is-null',
      'filter-between-ints',
      'filter-computed-lower-eq',
      'filter-contains-param',
      'filter-eq-string',
      'filter-fts-and-mode',
      'filter-in',
      'filter-is-null',
      'filter-like',
      'filter-nested-field-id',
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
      'filter-value-fn-call-exists-navigation-empty',
      'filter-value-fn-call-exists-navigation-map-negative-list',
      'filter-value-fn-call-has-key-literal-key',
      'filter-value-fn-call-now',
      'filter-value-fn-call-pick-literal-key-array',
      'filter-value-int-7',
      'filter-value-literal-document-map-f17-int1',
      'filter-value-literal-key-f42',
      'filter-value-navigation-empty',
      'filter-value-navigation-field-step',
      'filter-value-navigation-map-negative-list-step',
      'filter-value-navigation-positive-list-index-step',
      'filter-value-null',
      'filter-value-param-slot-one',
      'filter-value-param-slot-zero',
      'filter-value-query-ref',
      'filter-value-query-ref-projected-column',
      'filter-value-query-ref-slot-zero',
      'filter-value-string-x',
      'filter-vector-similarity',
      'foreachop-loop',
      'list-activity-scope-all-kind-all',
      'list-activity-with-options',
      'list-activity-without-options',
      'list-shape-stats-req-with-limit',
      'list-shape-stats-req-without-limit',
      'query-entry-plain',
      'query-entry-populated',
      'query-value-bin-010203',
      'query-value-f64-1-5',
      'query-value-int-one',
      'query-value-map-qty',
      'query-value-null',
      'query-value-str-k',
      'queryrecord-full-map-absent-id',
      'queryrecord-full-map-present-id',
      'queryrecord-full-row-id-with-i-and-o',
      'queryrecord-projection-absent-slot',
      'queryrecord-projection-nested-reflective-key',
      'queryrecord-projection-present-id',
      'queryrecord-projection-present-nil',
      'queryrecord-reject-full-unknown-member',
      'queryrecord-reject-projection-unknown-member',
      'queryrecord-reject-result-unknown-member',
      'queryrecord-result-binary-scalar',
      'queryrecord-result-nested-reflective-key',
      'queryrecord-result-scalar-absent-id',
      'queryrecord-result-scalar-present-id',
      'queryrecord-typed-apply-result',
      'queryrecord-typed-plan-result',
      'queryrecord-typed-status-result',
      'record-id-bin16',
      'repl-error-numeric-code',
      'repl-request-hello',
      'repl-request-hello-capabilities',
      'repl-request-hello-proto-ver-max',
      'repl-request-pull-both-optionals',
      'repl-request-pull-capabilities',
      'repl-request-pull-integer-boundaries',
      'repl-request-pull-minimal',
      'repl-request-pull-wait-ms',
      'reset-shape-stats-req',
      'scalar-bin-len-0',
      'scalar-bin-len-1',
      'scalar-bin-len-255',
      'scalar-bin-len-256',
      'schema-migration-metadata-canonical',
      'subscribeop-full',
      'subscribeop-minimal',
      'subscription-source-events-put',
      // Round fkts5: `SubscriptionSource` is the adapter-owned custom numeric
      // codec (numeric-keyed map 0/2/4), so its JSON accept rows are adapter
      // vectors (source.rs 74-120; subscription_tests.rs SOURCE_MINIMAL etc.).
      'subscription-source-minimal',
      'subscription-source-with-filter',
      'table-ref-main',
      'table-ref-pair',
      'transaction-info-committed-pending',
      'transaction-info-committed-visible',
      'transaction-info-indeterminate',
      'transaction-info-minimal',
      'transaction-info-populated',
      'typed-reply-status-error',
      'wire-fault-as_of_below_history_floor',
      'wire-fault-as_of_future_version',
      'wire-fault-as_of_reopen_required',
      'wire-fault-as_of_visibility_timeout',
      'wire-fault-backup_invalid_destination',
      'wire-fault-backup_io_error',
      'wire-fault-buffer_config_no_effect',
      'wire-fault-cross_family_collision',
      'wire-fault-cursor_id_conflict',
      'wire-fault-gateway_op_disallowed',
      'wire-fault-hmac_mismatch',
      'wire-fault-hmac_required',
      'wire-fault-internal',
      'wire-fault-invalid_owner',
      'wire-fault-invalid_username',
      'wire-fault-leaf-faults',
      'wire-fault-lock_timeout',
      'wire-fault-missing_required',
      'wire-fault-nesting_too_deep',
      'wire-fault-nesting_too_deep-limit',
      'wire-fault-online_backup_follower_read_only',
      'wire-fault-permission_denied',
      'wire-fault-read_only_replica',
      'wire-fault-rename_index_failed',
      'wire-fault-repository_replaced',
      'wire-fault-resync_required',
      'wire-fault-schema-leaf-faults',
      'wire-fault-schema_migration_checksum_mismatch',
      'wire-fault-schema_migration_durability_unavailable',
      'wire-fault-schema_migration_follower_read_only',
      'wire-fault-schema_migration_gap',
      'wire-fault-schema_migration_identity_mismatch',
      'wire-fault-schema_migration_in_doubt',
      'wire-fault-schema_migration_in_progress',
      'wire-fault-schema_migration_operation_deferred',
      'wire-fault-schema_migration_postcondition_failed',
      'wire-fault-schema_migration_predecessor_mismatch',
      'wire-fault-server_busy',
      'wire-fault-timeout',
      'wire-fault-transaction_aborted',
      'wire-fault-tx_already_open',
      'wire-fault-tx_handle_conflict',
      'wire-fault-tx_not_found',
      'wire-fault-tx_rollback_only',
      'wire-fault-tx_too_large',
      'wire-fault-tx_wrong_db',
      'wire-fault-tx_wrong_repo',
      'wire-fault-unique_requires_index',
      'wire-fault-unknown_repo_scope',
      'wire-fault-unknown_repo_scope-op',
      'wire-fault-unsupported_query_version',
      'wire-fault-user_exists',
      'wire-fault-visibility_future_version',
      'wire-fault-visibility_wait_invalid',
      'wire-fault-write_committed_visibility_pending',
    ]);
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
        // A lane #2618(b) flipped row carries the unknown member its client
        // skips, so its canonical re-encode drops it: compare against the
        // row's `canonicalHex` when the row carries one.
        const expected = vector.canonicalHex ?? vector.hex;
        if (actual !== expected) {
          failures.push(`${vector.name}: adapter re-encoded ${actual} != ${expected}`);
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
   * through the typed root codecs. The SW6a subscription families run
   * through the typed subscription readers (lane 3), whose strict classes
   * match the re-pinned JSON rows byte for byte. Every other family keeps
   * the contract shape (unit id 0, payload id 1).
   */
  const SUBSCRIPTION_REJECT_READERS: Readonly<Record<string, (bytes: Uint8Array) => unknown>> = {
    SubscriptionPush: decodePush,
    SubscriptionData: decodeSubscriptionData,
    SubscriptionResultValue: decodeGrant,
    // The typed reply envelope is the strict `TypedReplyDto::deserialize`
    // shape (NOT the QueryRecord carrier, which routes string-keyed maps to
    // the Direct `QueryValue` path): exactly one unsigned reply id in
    // 0,1,2,4,5,6,7,8, then the family payload, then finish (trailing ->
    // `decode`). A second envelope entry -> `multiple-entries`.
    TypedReplyDto: decodeTypedReplyDtoForReject,
    SeedRepositoryLiveStatus: decodeSeedRepositoryForReject,
    SeedCatalogueLiveStatus: decodeSeedCatalogueForReject,
    DVal: decodeDValForReject,
  };
  function decodeTypedReplyDtoForReject(bytes: Uint8Array): unknown {
    const reader = new StrictReader(bytes);
    const count = reader.readMapHeader();
    if (count !== 1) {
      throw new WireStrictError('multiple-entries', 'TypedReplyDto envelope must contain exactly one entry');
    }
    const id = reader.readIdentifier('TypedReplyDto reply_type_id');
    const LIVE_REPLY_IDS = [0, 1, 2, 4, 5, 6, 7, 8, 11, 12, 13, 15, 16, 17, 18, 20, 21, 25, 26, 27];
    if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0 || !LIVE_REPLY_IDS.includes(id)) {
      throw new WireStrictError('invalid-identifier', 'no typed reply owns this reply_type_id');
    }
    // Reply id 8 rides the REAL seed-status reader (the production typed
    // reply path): the generic carrier would classify the seed-status
    // payload shapes `positional-struct`, but the shared rows pin
    // `decode` / `invalid-identifier` through the row reader. Ids 13/18/25
    // (list-indexes / schema-receipt / describe-table) ride the SAME
    // production QueryRecord typed-reply readers.
    const value = id === 8
      ? readSeedStatusReply(reader, 5)
      : readTypedReplyPayload(reader, id);
    reader.finish();
    return value;
  }
  function decodeSeedRepositoryForReject(bytes: Uint8Array): unknown {
    const reader = new StrictReader(bytes);
    const row = readRepositoryLiveStatus(reader, 5);
    reader.finish();
    return row;
  }
  function decodeSeedCatalogueForReject(bytes: Uint8Array): unknown {
    const reader = new StrictReader(bytes);
    const row = readCatalogueLiveStatus(reader, 5);
    reader.finish();
    return row;
  }
  function decodeDValForReject(bytes: Uint8Array): unknown {
    const reader = new StrictReader(bytes);
    const value = readDVal(reader, 'DVal');
    reader.finish();
    return value;
  }
  function observeReject(vector: VectorRecord): { kind?: WireStrictErrorKind; message?: string } {
    const bytes = bytesOfHex(vector.hex);
    try {
      if (vector.family === 'root' && vector.type === 'DbRequest') {
        decodeRootForReject(bytes);
      } else if (vector.family === 'root' && vector.type === 'DbResponse') {
        decodeResponseForReject(bytes);
      } else if (SUBSCRIPTION_REJECT_READERS[vector.type] !== undefined) {
        SUBSCRIPTION_REJECT_READERS[vector.type]!(bytes);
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
    // No exclusions since lane #2618(b): the Rust JSON pins EVERY current
    // reject row (the formerly legacy extensible payload rows are accept
    // rows now, exercised by the accept tests above and by
    // typed-reply-families.test.ts).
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
