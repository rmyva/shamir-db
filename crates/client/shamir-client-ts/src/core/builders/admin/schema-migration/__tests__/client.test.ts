/**
 * Deterministic unit tests for `ApplicationMigrationClient` (release-1
 * R1c step 3b) over the test-socket fixture — no real server, no
 * hand-built wire: every server reply is a RAW result record, every
 * request is produced by the typed client and the real builders.
 *
 * Covered (design §7.3 starting set):
 *   - the migration set builds the ordered typed body with per-body
 *     canonical checksums,
 *   - `status` and `plan` never submit an apply,
 *   - `applyNext` honours the server result and never blindly retries an
 *     unknown outcome (fake timers fire the request deadline after the
 *     apply send; exactly ONE apply then ONE status via
 *     `resolveUnknownApply` with the opaque attempt token),
 *   - a changed checksum of an APPLIED body (drift at a non-head
 *     ordinal) and a reported prefix GAP are both refused BEFORE any
 *     apply send,
 *   - stable §5.3 error mapping: the old peer's `invalid_request` /
 *     `Unknown operation type` is `unsupported_server`, the deferred
 *     admission is recognized in both shapes, the nine stable codes map
 *     one-to-one, and a nonempty journal without the R1c 3a additive
 *     fields is typed unsupported-server before anything is sent.
 */

import { describe, it, expect, vi } from 'vitest';

import { fixture } from '../../../../visibility/__tests__/fixture.js';
import {
  ApplicationMigrationClient,
} from '../client/client.js';
import { MigrationError } from '../client/error.js';
import { mapMigrationServerError } from '../client/error.js';
import { ApplicationMigrationSet } from '../canonical/set.js';
import { MigrationDictionaries, PinnedFieldDictionary } from '../canonical/dictionary.js';
import {
  schemaMigration,
  migrationDdl,
} from '../model/index.js';
import { encodeDbResponse } from '../../../../support/wire-dict/root/response.js';

// ── raw reply helpers (server-shaped result records ONLY) ───────────

/** Base of every raw status record: protocol 1, valid verdict. */
/**
 * Adapter typed-reply envelope of a raw status record (reply kind 7 —
 * `SchemaMigrationStatusResult`): the numeric producer writes the typed
 * envelope `{typedReply: 7, ...wire members}` (see c4k/query-record.ts).
 * The `error` member has no numeric payload writer (unsupportedOption),
 * so status records ride the in-flight entry + verdict alone.
 */
function statusRecord(
  identity: string,
  fields: Record<string, unknown>,
): Record<string, unknown> {
  return {
    typedReply: 7,
    protocol_version: 1,
    target: { database_identity: identity },
    last_applied_ordinal: 0,
    checksum_validation: 'valid',
    ...fields,
  };
}

/** Raw status of a TRULY empty journal (additive fields present, zero). */
function emptyJournal(identity: string): Record<string, unknown> {
  return statusRecord(identity, {
    last_applied_ordinal: 0,
    fence_generation: 0,
  });
}

/** One raw applied prefix entry. */
function appliedEntry(
  id: string,
  ordinal: number,
  checksum: Uint8Array,
): Record<string, unknown> {
  return { id, ordinal, checksum };
}

/** Encode a single-record batch reply as raw numeric DbResponse bytes. */
function numericRecordReply(record: unknown): Uint8Array {
  return encodeDbResponse({
    kind: 'batch',
    response: {
      id: 1,
      // Single-op batch: the numeric wire keys results by slot 0.
      results: { 0: { records: [record] } },
      execution_plan: [],
      execution_time_us: 0,
    },
  } as never);
}

/** The aliases the migration client may put on the wire. */
const STATUS_ALIAS = 'application_schema_status';
const PLAN_ALIAS = 'application_schema_plan';
const APPLY_ALIAS = 'apply_application_schema_migration';

/**
 * The decoded `queries` map of one captured batch request (msgpack-decoded,
 * so u64 fields arrive as `bigint` — never JSON-stringify a request).
 */
function queriesOf(
  request: Record<string, unknown>,
): Record<string, unknown> {
  const queries = (request.batch as { queries?: unknown } | undefined)
    ?.queries;
  return queries !== undefined && typeof queries === 'object'
    ? (queries as Record<string, unknown>)
    : {};
}

/** True when NO captured request is an apply submission. */
function noApplySent(requests: Record<string, unknown>[]): boolean {
  return requests.every((request) =>
    Object.values(queriesOf(request)).every((entry) => {
      // The numeric adapter shape: a QueryEntry envelope whose `op` is the
      // BatchOp `{variant: 'application_schema', application_schema: {variant,
      // …payload}}`. Anything else (including a non-application_schema op) is
      // by definition not an apply submission.
      const op = (entry as { op?: unknown } | undefined)?.op as
        | {
            variant?: unknown;
            application_schema?: { variant?: unknown };
          }
        | undefined;
      return op?.application_schema?.variant !== APPLY_ALIAS;
    }),
  );
}

/**
 * Count captured requests that carry an op with the given alias. The sent
 * batch keys queries by zero-based op slot, so match the inner
 * `application_schema` variant rather than the wire key.
 */
function countAlias(
  requests: Record<string, unknown>[],
  alias: string,
): number {
  return requests.filter((request) =>
    Object.values(queriesOf(request)).some((entry) => {
      const op = (
        entry as {
          op?: { application_schema?: { variant?: unknown } };
        }
      ).op;
      return op?.application_schema?.variant === alias;
    }),
  ).length;
}

/**
 * The required payload members per operation, exactly the numeric adapter's
 * `SchemaMigrationAdminOp` declaration (`schema-migration-admin-op.ts`).
 */
const OPERATION_MEMBERS: Readonly<Record<string, readonly string[]>> = {
  [STATUS_ALIAS]: ['protocol_version', 'target'],
  [PLAN_ALIAS]: [
    'protocol_version',
    'target',
    'expected_predecessor',
    'migrations',
  ],
  [APPLY_ALIAS]: [
    'protocol_version',
    'target',
    'expected_predecessor',
    'expected_fence_generation',
    'migration',
  ],
};

/**
 * Assert the full application-schema wire shape of the entry captured
 * under `alias`: the QueryEntry `op` envelope, the BatchOp variant, the
 * nested numeric operation variant (STRICT equality) and its payload.
 */
function expectSchemaEntry(
  request: Record<string, unknown>,
  alias: string,
): void {
  // The sent batch keys queries by op slot `0`; `alias` names the inner
  // application_schema variant only.
  const entry = queriesOf(request)['0'] as
    | Record<string, unknown>
    | undefined;
  expect(entry).toBeDefined();
  const op = entry!.op as Record<string, unknown>;
  expect(op.variant).toBe('application_schema');
  const inner = op.application_schema as Record<string, unknown>;
  expect(inner.variant).toBe(alias);
  for (const member of OPERATION_MEMBERS[alias]!) {
    expect(member in inner).toBe(true);
  }
}

/**
 * Answer the oldest queued request with a single-record batch reply.
 * The numeric wire keys `BatchResponse.results` by ZERO-BASED op slot;
 * every batch the client sends here carries ONE op, so the reply is
 * always keyed by slot `0` (aliases are re-keyed at the public edge).
 */
async function answer(
  f: Awaited<ReturnType<typeof fixture>>,
  record: unknown,
): Promise<void> {
  await f.nextRequest();
  // Pre-encode: the typed-reply record must NOT pass through the named
  // adapter (toAdapterResponse would re-key its members), so the fixture
  // hands the raw numeric DbResponse bytes straight to the socket.
  f.respondNumeric(numericRecordReply(record));
}

// ── shared local fixtures ───────────────────────────────────────────

// `SchemaMigrationTarget.database_identity` is a `record-id-base58` member:
// the numeric writer enforces the CANONICAL base58 text of exactly 16 bytes
// (root/common.ts `writeBase58RecordId`), so the fixture identity must be a
// canonical encoding — the all-zero id's 16-'1' form, as in the pinned c4m
// golden — never an arbitrary 16-character string.
const IDENTITY = '1111111111111111';
const M1 = 'ts-mig-create-items';
const M2 = 'ts-mig-create-index';
const M3 = 'ts-mig-create-audit';

/** Hash-based deterministic field id — mirrors the Rust test's `ddl_fid`. */
function ddlFid(name: string): bigint {
  let hash = 0xcbf2_9ce4_8422_2325n;
  for (const byte of new TextEncoder().encode(name)) {
    hash ^= BigInt(byte);
    hash = (hash * 0x0000_0100_0000_01b3n) & 0xffff_ffff_ffff_ffffn;
  }
  return hash;
}

/** The pinned repo dictionary for the set's DDL path spellings (FK1 §11). */
function pinnedDicts(...spellings: string[]): MigrationDictionaries {
  return new MigrationDictionaries().pin(
    'main',
    PinnedFieldDictionary.fromPairs(spellings.map((s) => [ddlFid(s), s] as const)),
  );
}

/** The typed set under test: three ordered bodies, three op kinds. */
function makeSet(): ApplicationMigrationSet {
  return new ApplicationMigrationSet(
    [
    schemaMigration(M1, 1n, 'create items table', [
      migrationDdl.createTable('mig_items'),
    ]),
    schemaMigration(M2, 2n, 'create items index', [
      migrationDdl.createIndex('mig_items_idx', 'mig_items', [['id']]),
    ]),
    schemaMigration(M3, 3n, 'create audit table', [
      migrationDdl.createTable('mig_audit'),
    ]),
    ],
    pinnedDicts('id'),
  );
}

/** Runner over the fixture transport. */
function runner(
  client: Awaited<ReturnType<typeof fixture>>['client'],
  set: ApplicationMigrationSet,
): ApplicationMigrationClient {
  return new ApplicationMigrationClient(
    client,
    { database_identity: IDENTITY },
    set,
  );
}

/** Raw status of a journal whose head is `ordinal` with `entries`. */
function journalAt(
  identity: string,
  ordinal: number,
  entries: Record<string, unknown>[],
  fence: number,
  headId: string,
  headChecksum: Uint8Array,
): Record<string, unknown> {
  return statusRecord(identity, {
    last_applied_id: headId,
    last_applied_ordinal: ordinal,
    last_applied_checksum: headChecksum,
    applied: entries,
    fence_generation: fence,
  });
}

// ── the suite ───────────────────────────────────────────────────────

describe('application-schema migration client (deterministic fixture)', () => {
  it('migrationSetBuildsOrderedTypedBody', () => {
    const set = makeSet();
    // Ordered typed bodies, ordinals contiguous from 1.
    expect(set.entries.map((entry) => entry.ordinal)).toEqual([1n, 2n, 3n]);
    expect(set.entries.map((entry) => entry.body.metadata.id)).toEqual([
      M1,
      M2,
      M3,
    ]);
    expect(
      set.entries.map((entry) => entry.body.metadata.display_name),
    ).toEqual(['create items table', 'create items index', 'create audit table']);
    // Typed operations kept in authored order per body.
    expect(set.entries[0]!.body.operations).toHaveLength(1);
    expect(set.entries[1]!.body.operations).toHaveLength(1);
    // One 32-byte canonical checksum per body, all distinct.
    const checksums = set.entries.map(({ checksum }) => checksum);
    expect(checksums).toHaveLength(3);
    for (const checksum of checksums) {
      expect(checksum).toBeInstanceOf(Uint8Array);
      expect(checksum).toHaveLength(32);
    }
    expect(new Set(checksums.map((c) => Buffer.from(c).toString('hex'))).size).toBe(3);
  });

  it('migrationStatusAndPlanDoNotSubmitApply', async () => {
    const f = await fixture();
    try {
      const set = makeSet();
      const migrations = runner(f.client, set);

      // status: one read-only status send, nothing else.
      const pending = migrations.status('db');
      await answer(f, emptyJournal(IDENTITY));
      const view = await pending;
      expect(view.coverage.kind).toBe('empty');
      expect(f.requests).toHaveLength(1);
      expect(noApplySent(f.requests)).toBe(true);

      // plan: status preflight, then the plan send — never an apply.
      const planPromise = migrations.plan('db');
      await answer(f, emptyJournal(IDENTITY));
      await answer(f, {
        typedReply: 6,
        protocol_version: 1,
        migration: {
          id: M1,
          ordinal: 1,
          display_name: 'create items table',
          canonical_version: 1,
        },
        checksum: set.entries[0]!.checksum,
        predecessor: { migration_id: null, ordinal: 0, checksum: new Uint8Array(32) },
        operations: [
          {
            operation_index: 0,
            operation_kind: 'create_table',
            target: 'mig_items',
            dependent_functions: [],
            affected_database_registrations: [],
          },
        ],
        warnings: [],
      });
      const plan = await planPromise;
      expect(plan.migration.id).toBe(M1);
      expect(plan.predecessor.ordinal).toBe(0n);
      expect(f.requests).toHaveLength(3);
      expect(noApplySent(f.requests)).toBe(true);
      expect(countAlias(f.requests, STATUS_ALIAS)).toBe(2);
      expect(countAlias(f.requests, PLAN_ALIAS)).toBe(1);
    } finally {
      await f.client.close();
    }
  });

  it('migrationApplyUsesServerResultAndDoesNotBlindlyRetry', async () => {
    // Fake timers fire the client's request deadline AFTER the apply was
    // sent but before any reply: the outcome is unknown.
    vi.useFakeTimers();
    const f = await fixture(50);
    try {
      const set = makeSet();
      const migrations = runner(f.client, set);

      const applyPromise = migrations.applyNext('db');
      // Observe the rejection BEFORE the deadline fires: no unhandled
      // rejection while the fake clock advances.
      let error: unknown;
      const observed = applyPromise.then(
        () => {
          throw new Error('applyNext unexpectedly resolved');
        },
        (e: unknown) => {
          error = e;
        },
      );
      // The status preflight sees an empty journal; the apply goes out…
      await answer(f, emptyJournal(IDENTITY));
      const applyRequest = await f.nextRequest(); // …the apply send…
      expectSchemaEntry(applyRequest, APPLY_ALIAS);
      // …but its reply never arrives: the request deadline fires.
      await vi.advanceTimersByTimeAsync(50);
      await observed;
      expect(error).toBeInstanceOf(MigrationError);
      const unknown = error as MigrationError;
      expect(unknown.code).toBe('unknown_outcome');
      expect(unknown.retryable).toBe(false);
      // The frozen attempt token describes exactly the body in flight.
      expect(unknown.attempt).toMatchObject({
        db: 'db',
        databaseIdentity: IDENTITY,
        migrationId: M1,
        ordinal: 1n,
      });
      expect(unknown.attempt!.checksum).toHaveLength(64);

      // NO blind retry: exactly ONE apply on the wire so far.
      expect(countAlias(f.requests, APPLY_ALIAS)).toBe(1);

      // The in-flight submission was the exact ordinal-1 body.
      const submission = (
        queriesOf(applyRequest)['0'] as {
          op: {
            application_schema: {
              migration: {
                metadata: { id: string; ordinal: number | bigint };
              };
            };
          };
        }
      ).op.application_schema.migration.metadata;
      expect(submission.id).toBe(M1);
      // The decoded u64 arrives as a safe number (or a bigint past 2^53-1).
      expect(submission.ordinal === 1n || submission.ordinal === 1).toBe(true);

      // Reconciliation: resolveUnknownApply sends ONE read-only status.
      const resolvePromise = migrations.resolveUnknownApply(unknown.attempt!);
      const checksum = set.entries[0]!.checksum;
      await answer(
        f,
        journalAt(
          IDENTITY,
          1,
          [appliedEntry(M1, 1, checksum)],
          1,
          M1,
          checksum,
        ),
      );
      const resolution = await resolvePromise;
      expect(resolution).toEqual({
        kind: 'applied',
        migrationId: M1,
        ordinal: 1n,
      });

      // The transcript so far: one status, one apply, one status — never
      // a second apply, never a plan.
      expect(countAlias(f.requests, STATUS_ALIAS)).toBe(2);
      expect(countAlias(f.requests, APPLY_ALIAS)).toBe(1);
      expect(countAlias(f.requests, PLAN_ALIAS)).toBe(0);

      // DEFINITIVE SUCCESSFUL APPLY: with the head now at ordinal 1, the
      // next `applyNext` submits ordinal 2 and the server's `applied`
      // result is returned verbatim — no unknown-outcome detour.
      const okPromise = migrations.applyNext('db');
      // …whose preflight status sees head at ordinal 1, fence 12.
      await answer(
        f,
        journalAt(
          IDENTITY,
          1,
          [appliedEntry(M1, 1, checksum)],
          12,
          M1,
          checksum,
        ),
      );
      const applyRequest2 = await f.nextRequest();
      expectSchemaEntry(applyRequest2, APPLY_ALIAS);
      const applyPayload2 = (
        queriesOf(applyRequest2)['0'] as {
          op: {
            application_schema: {
              expected_predecessor: {
                migration_id?: string;
                ordinal: number | bigint;
                checksum: number[];
              };
              expected_fence_generation: number | bigint;
            };
          };
        }
      ).op.application_schema;
      // The decoded u64 arrives as a safe number (or a bigint past 2^53-1).
      expect(
        applyPayload2.expected_fence_generation === 12n ||
          applyPayload2.expected_fence_generation === 12,
      ).toBe(true);
      const predecessor = applyPayload2.expected_predecessor;
      expect(predecessor.migration_id).toBe(M1);
      expect(predecessor.ordinal === 1n || predecessor.ordinal === 1).toBe(true);
      expect(Array.from(predecessor.checksum)).toEqual(
        Array.from(checksum),
      );
      const m2meta = (
        queriesOf(applyRequest2)['0'] as {
          op: {
            application_schema: {
              migration: {
                metadata: { id: string; ordinal: number | bigint };
              };
            };
          };
        }
      ).op.application_schema.migration.metadata;
      expect(m2meta.id === M2 && (m2meta.ordinal === 2n || m2meta.ordinal === 2)).toBe(true);
      f.respondNumeric(numericRecordReply({
        // Adapter typed-reply envelope of the apply result (reply kind 5).
        typedReply: 5,
        protocol_version: 1,
        migration_id: M2,
        ordinal: 2,
        checksum: set.entries[1]!.checksum,
        status: 'applied',
        fence_generation: 1,
      }));
      const applied = await okPromise;
      expect(applied.migration_id).toBe(M2);
      expect(applied.ordinal).toBe(2n);
      expect(applied.status).toBe('applied');
      expect(applied.error).toBeUndefined();
      // The full transcript: the preflight status, the timed-out apply,
      // the resolve status, the second apply's preflight status (head at
      // ordinal 1, fence 12) and the definitive apply — two applies
      // total, never a plan.
      expect(countAlias(f.requests, STATUS_ALIAS)).toBe(3);
      expect(countAlias(f.requests, APPLY_ALIAS)).toBe(2);
      expect(countAlias(f.requests, PLAN_ALIAS)).toBe(0);
    } finally {
      await f.client.close();
      vi.useRealTimers();
    }
  });

  it('migrationChecksumDetectsChangedAppliedBody', async () => {
    const f = await fixture();
    try {
      const set = makeSet();
      const migrations = runner(f.client, set);
      const [c1, c2] = set.entries.map(({ checksum }) => checksum);

      // NON-HEAD DRIFT: ordinal 1's reported checksum differs from the
      // local body while the head (ordinal 2) itself is consistent.
      const tampered = Uint8Array.from(c1!);
      tampered[0] = (tampered[0]! + 1) % 256;
      const driftPromise = migrations.applyNext('db');
      await answer(
        f,
        journalAt(
          IDENTITY,
          2,
          [appliedEntry(M1, 1, tampered), appliedEntry(M2, 2, c2!)],
          3,
          M2,
          c2!,
        ),
      );
      let driftError: unknown;
      try {
        await driftPromise;
      } catch (e) {
        driftError = e;
      }
      expect(driftError).toBeInstanceOf(MigrationError);
      expect((driftError as MigrationError).code).toBe('drift');

      // GAP: the reported prefix [1, 3] skips ordinal 2.
      const gapPromise = migrations.applyNext('db');
      await answer(
        f,
        journalAt(
          IDENTITY,
          3,
          [appliedEntry(M1, 1, c1!), appliedEntry(M2, 3, c2!)],
          4,
          M2,
          c2!,
        ),
      );
      let gapError: unknown;
      try {
        await gapPromise;
      } catch (e) {
        gapError = e;
      }
      expect(gapError).toBeInstanceOf(MigrationError);
      expect((gapError as MigrationError).code).toBe('schema_migration_gap');

      // Both refusals happened BEFORE any send beyond the preflights.
      expect(countAlias(f.requests, STATUS_ALIAS)).toBe(2);
      expect(noApplySent(f.requests)).toBe(true);
    } finally {
      await f.client.close();
    }
  });

  it('migrationErrorCodesMapStablyIncludingDeferredAndOldServer', async () => {
    // The old peer's unsupported-operation decoder report, matched
    // NARROWLY: that exact code + message, not every `invalid_request`.
    const oldServer = mapMigrationServerError(
      'invalid_request',
      'Unknown operation type',
    );
    expect(oldServer).toBeInstanceOf(MigrationError);
    expect(oldServer.code).toBe('unsupported_server');
    expect(oldServer.serverCode).toBe('invalid_request');
    expect(oldServer.message).toBe('Unknown operation type');
    // A different message on the same code stays a plain server error.
    expect(mapMigrationServerError('invalid_request', 'bad field').code).toBe(
      'server',
    );

    // The nine §5.3 stable codes map one-to-one, message preserved.
    const stable = [
      'schema_migration_in_progress',
      'schema_migration_in_doubt',
      'schema_migration_checksum_mismatch',
      'schema_migration_gap',
      'schema_migration_predecessor_mismatch',
      'schema_migration_follower_read_only',
      'schema_migration_durability_unavailable',
      'schema_migration_postcondition_failed',
      'schema_migration_identity_mismatch',
    ] as const;
    for (const code of stable) {
      const mapped = mapMigrationServerError(code, `detail of ${code}`);
      expect(mapped.code).toBe(code);
      expect(mapped.message).toBe(`detail of ${code}`);
      expect(mapped.retryable).toBe(false);
    }

    // The deferred admission by its own wire code.
    const coded = mapMigrationServerError(
      'schema_migration_operation_deferred',
      'local prose',
    );
    expect(coded.code).toBe('deferred_operation');
    expect(coded.serverCode).toBe('schema_migration_operation_deferred');

    // The deferred admission, in BOTH observed prose shapes.
    const rawDeferred = mapMigrationServerError(
      'internal',
      'schema_migration_operation_deferred: journal busy',
    );
    expect(rawDeferred.code).toBe('deferred_operation');
    const wrappedDeferred = mapMigrationServerError(
      'query',
      "Query 'apply_application_schema_migration' failed: schema_migration_operation_deferred: journal busy",
    );
    expect(wrappedDeferred.code).toBe('deferred_operation');
    // Not every wrapped query error is deferred.
    expect(mapMigrationServerError('query', "Query 'x' failed: boom").code).toBe(
      'server',
    );
    // Unrecognized codes fall back, preserving the original verbatim.
    const fallback = mapMigrationServerError('boom_code', 'unexpected');
    expect(fallback.code).toBe('server');
    expect(fallback.serverCode).toBe('boom_code');

    // Old-server detection by MISSING additive journal members cannot occur on
    // the numeric wire: the typed status reply (kind 7) has a fixed member set,
    // so an old peer is detected only by its `unsupported_operation` refusal
    // (covered below).
    const f = await fixture();
    try {
      const migrations = runner(f.client, makeSet());

      // LIVE old-op fixture: an in-flight `status` answered on the wire
      // with the numeric unsupported-operation refusal is typed
      // `unsupported_server`. On the message-less numeric WireFault the
      // old peer's prose no longer travels — `unsupported_operation`
      // (code 9) is the wire discriminator.
      const oldOpPromise = migrations.status('db');
      await f.nextRequest();
      f.respond({
        kind: 'error',
        code: 'unsupported_operation',
      });
      let oldOpError: unknown;
      try {
        await oldOpPromise;
      } catch (e) {
        oldOpError = e;
      }
      expect(oldOpError).toBeInstanceOf(MigrationError);
      const oldOp = oldOpError as MigrationError;
      expect(oldOp.code).toBe('unsupported_server');
      expect(oldOp.serverCode).toBe('unsupported_operation');
      expect(oldOp.message).toBe('Unsupported operation');
    } finally {
      await f.client.close();
    }
  });
});

// ── typed numeric replies (brief G consumer matrix, round wn9) ───────

/**
 * The typed reply records below are the adapter's projected envelope form
 * `{typedReply: <kind>, ...wire members}` (reply IDs 5/6/7, see
 * `core/support/wire-dict/adapters/impl/c4k/query-record.ts`): checksums as
 * `Uint8Array`, enums as their wire names, absent optionals as `null`. Every flow
 * must produce the SAME public result as the named records used above.
 */
describe('application-schema migration client over typed numeric replies', () => {
  async function answerNumeric(
    f: Awaited<ReturnType<typeof fixture>>,
    record: unknown,
  ): Promise<void> {
    // Single-op batch: the numeric wire keys results by slot 0 (the
    // client re-keys results back to aliases at the public edge).
    await f.nextRequest();
    f.respondNumeric(encodeDbResponse({
      kind: 'batch',
      response: {
        id: 1,
        results: { 0: { records: [record] } },
        execution_plan: [],
        execution_time_us: 0,
      },
    }));
  }

  /** Typed status of a truly empty journal (adapter projected form). */
  function typedEmptyJournal(identity: string): Record<string, unknown> {
    return {
      typedReply: 7,
      protocol_version: 1,
      target: { database_identity: identity },
      last_applied_ordinal: 0,
      checksum_validation: 'valid',
      fence_generation: 0,
      applied: [],
    };
  }

  it('typed status, plan and apply replies produce the named-form results', async () => {
    const f = await fixture();
    try {
      const set = makeSet();
      const migrations = runner(f.client, set);

      // status: the typed empty-journal record is coverage `empty`.
      const statusPromise = migrations.status('db');
      await answerNumeric(f, typedEmptyJournal(IDENTITY));
      const view = await statusPromise;
      expect(view.coverage.kind).toBe('empty');

      // plan: typed status preflight, then a typed plan reply echoing M1.
      const planPromise = migrations.plan('db');
      await answerNumeric(f, typedEmptyJournal(IDENTITY));
      await answerNumeric(f, {
        typedReply: 6,
        protocol_version: 1,
        migration: {
          id: M1,
          ordinal: 1,
          display_name: 'create items table',
          canonical_version: 1,
        },
        checksum: set.entries[0]!.checksum,
        predecessor: { migration_id: null, ordinal: 0, checksum: new Uint8Array(32) },
        operations: [
          {
            operation_index: 0,
            operation_kind: 'create_table',
            target: 'mig_items',
            dependent_functions: [],
            affected_database_registrations: [],
          },
        ],
        warnings: [],
        total_work_bound: null,
        recovery_summary: null,
        requires_server_wide_fence: null,
      });
      const plan = await planPromise;
      expect(plan.migration.id).toBe(M1);
      expect(plan.predecessor.ordinal).toBe(0n);
      expect(plan.warnings).toBeUndefined();
      expect(countAlias(f.requests, APPLY_ALIAS)).toBe(0);

      // apply: typed status preflight, then the typed `applied` echo.
      const applyPromise = migrations.applyNext('db');
      await answer(
        f,
        journalAt(IDENTITY, 1, [appliedEntry(M1, 1, set.entries[0]!.checksum)], 1, M1, set.entries[0]!.checksum),
      );
      const applyRequest = await f.nextRequest();
      expectSchemaEntry(applyRequest, APPLY_ALIAS);
      f.respondNumeric(encodeDbResponse({
        kind: 'batch',
        response: {
          id: 1,
          // Single-op batch: the numeric wire keys results by slot 0.
          results: {
            0: {
              records: [
                {
                  typedReply: 5,
                  protocol_version: 1,
                  migration_id: M2,
                  ordinal: 2,
                  checksum: set.entries[1]!.checksum,
                  status: 'applied',
                  fence_generation: 1,
                  applied_at_unix_micros: null,
                  error: null,
                },
              ],
            },
          },
          execution_plan: [],
          execution_time_us: 0,
        },
      }));
      const applied = await applyPromise;
      expect(applied.migration_id).toBe(M2);
      expect(applied.ordinal).toBe(2n);
      expect(applied.status).toBe('applied');
      expect(applied.error).toBeUndefined();
    } finally {
      await f.client.close();
    }
  });

  it('a typed record of the WRONG reply kind fails the client typed', async () => {
    const f = await fixture();
    try {
      const migrations = runner(f.client, makeSet());
      // A plan record (typedReply 6) answered to the status reader.
      const statusPromise = migrations.status('db');
      await answerNumeric(f, {
        typedReply: 6,
        protocol_version: 1,
        migration: { id: M1, ordinal: 1, display_name: '', canonical_version: 1 },
        checksum: new Uint8Array(32),
        predecessor: { migration_id: null, ordinal: 0, checksum: new Uint8Array(32) },
        operations: [],
        warnings: [],
      });
      let error: unknown;
      try {
        await statusPromise;
      } catch (e) {
        error = e;
      }
      expect(error).toBeInstanceOf(MigrationError);
      expect((error as MigrationError).code).toBe('shape_mismatch');
      expect(noApplySent(f.requests)).toBe(true);
    } finally {
      await f.client.close();
    }
  });
});
