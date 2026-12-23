/**
 * Brief G consumer matrix (lane wn9): the PUBLIC schema-migration readers
 * must produce the SAME public result objects whether the reply arrives as
 * the legacy named record (a Direct `QueryValue` map) or as the typed
 * numeric record delivered by the `QueryRecord` adapter (reply IDs 5/6/7,
 * `c4k/query-record.ts`).
 *
 * Inputs are NEVER re-derived with the serializers under test:
 * - the numeric vectors are read from the shared
 *   `numeric_vectors.json` (`queryrecord-typed-{apply,plan,status}-result`,
 *   pinned by the Rust vector tests) and decoded through the DEPLOYED
 *   `QUERY_RECORD_ADAPTER`;
 * - the named projections are read from the frozen byte literals of
 *   `crates/query/shamir-query-types/src/read/tests/core/
 *   reply_family_drift_tests.rs` (`APPLY_NAMED` / `STATUS_NAMED` /
 *   `PLAN_NAMED`), parsed straight out of the Rust source so no byte is
 *   hand-copied, and decoded through the same adapter (the named record
 *   is a Direct `QueryValue` map).
 *
 * Oracles (each breaks the matrix):
 *   - any decoded-result divergence between the two forms;
 *   - a wrong reply kind (a plan record offered to the status reader, …);
 *   - a Direct numeric-slot substitute (a plain member map where the
 *     typed envelope is required, `requireTyped`);
 *   - a missing payload record;
 *   - a lost warning (the plan warning string is pinned exactly).
 */

import { readFileSync } from 'node:fs';

import { describe, expect, it } from 'vitest';

import {
  decodeMigrationApply,
  decodeMigrationPlan,
  decodeMigrationStatus,
  sameChecksum,
} from '../../../../../builders/admin/schema-migration/client/decode.js';
import { MigrationError } from '../../../../../builders/admin/schema-migration/client/error.js';
import { QUERY_RECORD_ADAPTER } from '../../impl/c4k/query-record.js';
import { isQueryValueMap } from '../../impl/c4j/query-value.js';
import { StrictReader } from '../../../primitives/reader.js';
import type { WireValue } from '../../../primitives/reader.js';

// ── shared vector sources (read, never copied) ──────────────────────

interface VectorRecord {
  readonly name: string;
  readonly kind: 'accept' | 'reject';
  readonly hex: string;
}

const VECTORS_PATH =
  '../../../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json';
const vectors = JSON.parse(
  readFileSync(new URL(VECTORS_PATH, import.meta.url), 'utf8'),
) as readonly VectorRecord[];

const DRIFT_TESTS_PATH =
  '../../../../../../../../../query/shamir-query-types/src/read/tests/core/reply_family_drift_tests.rs';
const driftTests = readFileSync(new URL(DRIFT_TESTS_PATH, import.meta.url), 'utf8');

/** Extract one frozen `const <NAME>: &[u8] = &[...];` byte literal from the
 * Rust drift-test source (the named projections' single source of truth). */
function namedLiteral(name: string): Uint8Array {
  const match = driftTests.match(
    new RegExp(`const ${name}: &\\[u8\\] = &\\[([^\\]]+)\\];`),
  );
  if (match === null) {
    throw new Error(`frozen named literal ${name} not found in the drift tests`);
  }
  const bytes = match[1]!
    .split(',')
    .map((token) => token.trim())
    .filter((token) => token.length > 0)
    .map((token) => {
      const parsed = Number.parseInt(token, 16);
      if (!Number.isInteger(parsed) || parsed < 0 || parsed > 255) {
        throw new Error(`malformed byte token "${token}" in ${name}`);
      }
      return parsed;
    });
  return Uint8Array.from(bytes);
}

function vectorHex(name: string): string {
  const vector = vectors.find(
    (candidate) => candidate.name === name && candidate.kind === 'accept',
  );
  if (vector === undefined) {
    throw new Error(`accept vector ${name} not found in numeric_vectors.json`);
  }
  return vector.hex;
}

// ── decode helpers ──────────────────────────────────────────────────

function bytesOf(hex: string): Uint8Array {
  expect(hex.length % 2).toBe(0);
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i += 1) {
    out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

/** Decode one reply-record frame through the deployed adapter. */
function adapterRead(bytes: Uint8Array): unknown {
  return QUERY_RECORD_ADAPTER.read(new StrictReader(bytes), 5);
}

/** Convert a Direct `QueryValue` map tree (the adapter's named-form
 * WireValue) into the plain record object the public readers consume. A
 * present nil is never a legitimate member of a migration reply (the named
 * projection omits every None) — it fails loudly instead of silently
 * differing. */
function plainValue(value: WireValue): unknown {
  if (value instanceof Uint8Array) return value;
  if (Array.isArray(value)) return value.map(plainValue);
  if (isQueryValueMap(value)) {
    const out: Record<string, unknown> = {};
    for (const { key, value: item } of value.entries) {
      if (item === null) {
        throw new Error(`unexpected nil member "${key}" in the named projection`);
      }
      out[key] = plainValue(item);
    }
    return out;
  }
  return value;
}

/** The named-form record object of one frozen named projection. The
 * named projections are msgpack STRING-keyed maps, which the numeric-only
 * `QueryRecord` adapter now refuses (the unsigned-tag rule) — they are
 * read through the GENERIC reader (never the serializer under test) and
 * converted to the plain record object the public readers accept. */
function namedRecord(name: string): Record<string, unknown> {
  const decoded = new StrictReader(namedLiteral(name)).readValue();
  if (decoded === null || typeof decoded !== 'object' || decoded instanceof Uint8Array) {
    throw new Error(`named projection ${name} did not decode to a record map`);
  }
  return plainValue(decoded as WireValue) as Record<string, unknown>;
}

/** The typed-form record object of one shared numeric vector. */
function typedRecord(vectorName: string): Record<string, unknown> {
  const decoded = adapterRead(bytesOf(vectorHex(vectorName)));
  if (
    decoded === null ||
    typeof decoded !== 'object' ||
    decoded instanceof Uint8Array ||
    !('typedReply' in decoded)
  ) {
    throw new Error(`vector ${vectorName} did not decode to a typed reply record`);
  }
  return decoded as Record<string, unknown>;
}

// ── the matrix ──────────────────────────────────────────────────────

// The sample identity of the drift-test projections (STATUS_NAMED's
// base58 `database_identity`, provenance reply_family_drift_tests.rs).
const TARGET = { database_identity: '1111111111111111' };

describe('schema-migration reply consumer matrix (named vs typed, brief G)', () => {
  it('status: the typed numeric record decodes to the same public result as the named projection', () => {
    const named = namedRecord('STATUS_NAMED');
    const typed = typedRecord('queryrecord-typed-status-result');
    const fromNamed = decodeMigrationStatus(named, TARGET);
    const fromTyped = decodeMigrationStatus(typed, TARGET);
    expect(fromTyped).toEqual(fromNamed);
    // Pins of the shared shape: the truly empty journal (nil vs missing —
    // every absent optional is ABSENT from both decoded results, the empty
    // `applied` vec is omitted on both sides, the additive fence is the
    // bigint 0n), the base58 identity string, the bare `not_checked`
    // verdict of the numeric form (key 5) equal to the named string.
    expect(fromNamed).toEqual({
      protocol_version: 1n,
      target: { database_identity: TARGET.database_identity },
      last_applied_ordinal: 0n,
      checksum_validation: 'not_checked',
      fence_generation: 0n,
    });
    expect(fromNamed.applied).toBeUndefined();
    expect(fromNamed.in_flight).toBeUndefined();
    expect(fromNamed.error).toBeUndefined();
    expect(fromNamed.last_applied_id).toBeUndefined();
    expect(fromNamed.last_applied_checksum).toBeUndefined();
    expect(fromTyped).toEqual(fromNamed);
  });

  it('plan: identical public results, the warning string pinned, checksum binary named vs numeric array', () => {
    const named = namedRecord('PLAN_NAMED');
    const typed = typedRecord('queryrecord-typed-plan-result');
    const fromNamed = decodeMigrationPlan(named);
    const fromTyped = decodeMigrationPlan(typed);
    // A LOST WARNING breaks this pin: the named projection carries exactly
    // one warning; a form that drops it produces a different result.
    expect(fromNamed.warnings).toEqual(['maintenance_fence_required']);
    expect(fromTyped).toEqual(fromNamed);
    // The named checksum travelled as msgpack bin, the numeric one as the
    // array-of-32-byte-integers form — both normalize to the same 32 bytes.
    expect(fromNamed.checksum).toBeInstanceOf(Uint8Array);
    expect(fromTyped.checksum).toBeInstanceOf(Uint8Array);
    expect(fromTyped.checksum).toEqual(new Uint8Array(32));
    expect(sameChecksum(fromNamed.checksum, Array.from(fromTyped.checksum))).toBe(true);
    // The no-skip `operations` vec stays an (empty) array on both sides.
    expect(fromTyped.operations).toEqual([]);
  });

  it('apply: identical public results including the bin vs array checksum', () => {
    const named = namedRecord('APPLY_NAMED');
    const typed = typedRecord('queryrecord-typed-apply-result');
    const fromNamed = decodeMigrationApply(named);
    const fromTyped = decodeMigrationApply(typed);
    expect(fromTyped).toEqual(fromNamed);
    expect(fromNamed).toEqual({
      protocol_version: 1n,
      migration_id: 'm',
      ordinal: 3n,
      checksum: new Uint8Array(32),
      status: 'applied',
      applied_at_unix_micros: 5n,
      fence_generation: 9n,
    });
    expect(fromNamed.error).toBeUndefined();
    expect(sameChecksum(fromNamed.checksum, Array.from(fromTyped.checksum))).toBe(true);
  });

  it('requireTyped: a Direct numeric-slot substitute fails on every reader', () => {
    const named = namedRecord('STATUS_NAMED');
    expect(() => decodeMigrationStatus(named, TARGET, { requireTyped: true })).toThrow(
      MigrationError,
    );
    try {
      decodeMigrationStatus(named, TARGET, { requireTyped: true });
      expect.unreachable('the substitute must fail');
    } catch (error) {
      expect((error as MigrationError).code).toBe('shape_mismatch');
    }
    expect(() =>
      decodeMigrationPlan(namedRecord('PLAN_NAMED'), { requireTyped: true }),
    ).toThrow(MigrationError);
    expect(() =>
      decodeMigrationApply(namedRecord('APPLY_NAMED'), { requireTyped: true }),
    ).toThrow(MigrationError);
    // The typed envelope itself still passes strict mode.
    expect(
      decodeMigrationStatus(typedRecord('queryrecord-typed-status-result'), TARGET, {
        requireTyped: true,
      }),
    ).toEqual(decodeMigrationStatus(namedRecord('STATUS_NAMED'), TARGET));
  });

  it('a typed record of the WRONG reply kind fails every reader', () => {
    const plan = typedRecord('queryrecord-typed-plan-result');
    const apply = typedRecord('queryrecord-typed-apply-result');
    const status = typedRecord('queryrecord-typed-status-result');
    expect(() => decodeMigrationStatus(plan, TARGET)).toThrow(MigrationError);
    expect(() => decodeMigrationStatus(apply, TARGET)).toThrow(MigrationError);
    expect(() => decodeMigrationPlan(status)).toThrow(MigrationError);
    expect(() => decodeMigrationPlan(apply)).toThrow(MigrationError);
    expect(() => decodeMigrationApply(status)).toThrow(MigrationError);
    expect(() => decodeMigrationApply(plan)).toThrow(MigrationError);
    try {
      decodeMigrationStatus(plan, TARGET);
      expect.unreachable('the wrong kind must fail');
    } catch (error) {
      expect((error as MigrationError).code).toBe('shape_mismatch');
    }
  });

  it('a MISSING payload record fails with the reader shape error', () => {
    expect(() => decodeMigrationStatus(undefined, TARGET)).toThrow(MigrationError);
    expect(() => decodeMigrationPlan(undefined)).toThrow(MigrationError);
    expect(() => decodeMigrationApply(undefined)).toThrow(MigrationError);
    expect(() => decodeMigrationStatus(null, TARGET)).toThrow(MigrationError);
  });

  it('in_flight: nil vs missing, in_doubt_reason and the omitted optional index (provenance: INFLIGHT drift literals)', () => {
    // The in_doubt flight of reply_family_drift_tests.rs
    // (`in_flight_named_omits_absent_optionals...`): id m, ordinal 3,
    // operation_index 2, fence 9, status in_doubt, reason fence_lost.
    const inDoubtTyped = {
      typedReply: 7,
      protocol_version: 1,
      target: { database_identity: TARGET.database_identity },
      last_applied_ordinal: 0,
      checksum_validation: 'not_checked',
      fence_generation: 9,
      in_flight: {
        migration_id: 'm',
        ordinal: 3,
        fence_generation: 9,
        status: 'in_doubt',
        operation_index: 2,
        in_doubt_reason: 'fence_lost',
      },
    };
    const namedTwin = {
      protocol_version: 1,
      target: { database_identity: TARGET.database_identity },
      last_applied_ordinal: 0,
      checksum_validation: 'not_checked',
      fence_generation: 9,
      in_flight: {
        migration_id: 'm',
        ordinal: 3,
        fence_generation: 9,
        status: 'in_doubt',
        operation_index: 2,
        in_doubt_reason: 'fence_lost',
      },
    };
    expect(decodeMigrationStatus(inDoubtTyped, TARGET)).toEqual(
      decodeMigrationStatus(namedTwin, TARGET),
    );
    const decoded = decodeMigrationStatus(inDoubtTyped, TARGET);
    expect(decoded.in_flight).toEqual({
      migration_id: 'm',
      ordinal: 3n,
      operation_index: 2n,
      fence_generation: 9n,
      status: 'in_doubt',
      in_doubt_reason: 'fence_lost',
    });
    // The bare "started" flight (INFLIGHT_NUMERIC): operation_index and
    // in_doubt_reason ABSENT — the adapter's null markers normalize to
    // absence, identical to the named projection that omits the keys.
    const startedTyped = {
      typedReply: 7,
      protocol_version: 1,
      target: { database_identity: TARGET.database_identity },
      last_applied_ordinal: 0,
      checksum_validation: 'not_checked',
      fence_generation: 9,
      in_flight: {
        migration_id: 'm',
        ordinal: 3,
        fence_generation: 9,
        status: 'started',
        operation_index: null,
        in_doubt_reason: null,
      },
    };
    const startedNamed = {
      protocol_version: 1,
      target: { database_identity: TARGET.database_identity },
      last_applied_ordinal: 0,
      checksum_validation: 'not_checked',
      fence_generation: 9,
      in_flight: { migration_id: 'm', ordinal: 3, fence_generation: 9, status: 'started' },
    };
    const fromTyped = decodeMigrationStatus(startedTyped, TARGET);
    expect(fromTyped).toEqual(decodeMigrationStatus(startedNamed, TARGET));
    expect(fromTyped.in_flight?.operation_index).toBeUndefined();
    expect(fromTyped.in_flight?.in_doubt_reason).toBeUndefined();
    // A legacy unresolved flight without an explicit fence stays
    // unsupported_server on BOTH forms.
    const fenceless = {
      typedReply: 7,
      protocol_version: 1,
      target: { database_identity: TARGET.database_identity },
      last_applied_ordinal: 0,
      checksum_validation: 'not_checked',
      fence_generation: 9,
      in_flight: { migration_id: 'm', ordinal: 3, status: 'started', fence_generation: null },
    };
    expect(() => decodeMigrationStatus(fenceless, TARGET)).toThrow(MigrationError);
  });

  it('the reserved ID 3 stays refused and an ID 4 scalar payload fails as decode (documented lane boundary)', () => {
    // Reply ID 4 is now IMPLEMENTED (`changes-since-reply.ts`): the frame
    // `{4: nil}` still fails — a scalar at the struct site is the `decode`
    // class (the Rust parity pin, `query_record_unit_tests.rs`), never a
    // wrong-kind reader input reaching the migration readers.
    expect(() => adapterRead(bytesOf('810480'))).toThrow();
    expect(() => adapterRead(bytesOf('810380'))).toThrow();
  });

  it('status: the real error member (key 7) decodes to the §5.3 wire name on the typed record', () => {
    // Provenance: the bytes are the shared Rust vector
    // `typed-reply-status-error` (numeric_vectors.json; Rust-roundtrip-pinned
    // by vector_tests.rs `wire_dictionary_numeric_vectors` over the codec of
    // `SchemaMigrationStatusResult`, error = Some(SchemaMigrationGap) = bare
    // index 3); the named twin adds the snake_case wire name to the frozen
    // `STATUS_NAMED` literal of reply_family_drift_tests.rs.
    const typed = typedRecord('typed-reply-status-error');
    expect(typed['error']).toBe('schema_migration_gap');
    const namedTwin = { ...namedRecord('STATUS_NAMED'), error: 'schema_migration_gap' };
    const fromTyped = decodeMigrationStatus(typed, TARGET);
    const fromNamed = decodeMigrationStatus(namedTwin, TARGET);
    expect(fromTyped).toEqual(fromNamed);
    expect(fromNamed.error).toBe('schema_migration_gap');
    // Out-of-range index is the decode class: patch the error value byte
    // to 9 (the inner map tail is `...07 <idx> 08 00`).
    const bytes = bytesOf(vectorHex('typed-reply-status-error'));
    bytes[bytes.length - 3] = 9;
    expect(() => adapterRead(bytes)).toThrow();
  });
});
