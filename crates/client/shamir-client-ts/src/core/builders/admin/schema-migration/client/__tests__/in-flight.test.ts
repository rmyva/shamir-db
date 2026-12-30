/**
 * Deterministic unit tests for the UNRESOLVED-journal classification
 * (release-1 R1c 3b follow-up finding 4): every unresolved branch —
 * `plan` preflight, unmatched `applyNext` flight, the matching head in
 * `resolveUnknownApply`, and a DIFFERENT migration's flight beside a
 * reported state code. Matching-flight classification uses server state
 * codes 60/61 before event-kind fallback; exact applied-prefix proof for
 * an earlier attempt wins over either code from a later flight.
 * Every thrown/returned promise is observed before any reply is
 * delivered; request counts assert nothing beyond the single status
 * query is ever sent (no apply, no plan, no retry).
 */

import { afterEach, describe, it, expect } from 'vitest';

import { fixture } from '../../../../../visibility/__tests__/fixture.js';
import { ApplicationMigrationClient } from '../client.js';
import { MigrationError } from '../error.js';
import { ApplicationMigrationSet } from '../../canonical/set.js';
import { MigrationDictionaries, PinnedFieldDictionary } from '../../canonical/dictionary.js';
import { schemaMigration, migrationDdl } from '../../model/index.js';
import { encodeDbResponse } from '../../../../../support/wire-dict/root/response.js';

/** Hash-based deterministic field id — mirrors the Rust test's `ddl_fid`. */
function ddlFid(name: string): bigint {
  let hash = 0xcbf2_9ce4_8422_2325n;
  for (const byte of new TextEncoder().encode(name)) {
    hash ^= BigInt(byte);
    hash = (hash * 0x0000_0100_0000_01b3n) & 0xffff_ffff_ffff_ffffn;
  }
  return hash;
}

/** Pin the DDL path spellings used by `makeSet` for repo "main" (FK1 §11). */
function pinnedDicts(...spellings: string[]): MigrationDictionaries {
  return new MigrationDictionaries().pin(
    'main',
    PinnedFieldDictionary.fromPairs(spellings.map((s) => [ddlFid(s), s] as const)),
  );
}

/**
 * Fixture wrapper that tracks every opened ShamirClient so `afterEach`
 * can close them all — the bounded mock socket owns a read loop, so an
 * unclosed client would leak it across tests.
 */
const openClients: Awaited<ReturnType<typeof fixture>>['client'][] = [];

async function openFixture(
  requestTimeoutMs = 0,
): Promise<Awaited<ReturnType<typeof fixture>>> {
  const f = await fixture(requestTimeoutMs);
  openClients.push(f.client);
  return f;
}

afterEach(async () => {
  for (const client of openClients.splice(0)) {
    await client.close();
  }
});

// ── raw reply helpers (server-shaped result records ONLY) ───────────

const IDENTITY = '1111111111111111';
const M1 = 'ts-mig-create-items';
const M2 = 'ts-mig-create-index';
const OTHER = 'ts-mig-other-owner';

const STATUS_ALIAS = 'application_schema_status';
const PLAN_ALIAS = 'application_schema_plan';
const APPLY_ALIAS = 'apply_application_schema_migration';

/**
 * Adapter typed-reply envelope of a raw status record (reply kind 7 —
 * `SchemaMigrationStatusResult`, see c4k/query-record.ts): the numeric
 * producer writes `{typedReply: 7, ...wire members}`. The `error` member
 * is decoded from the wire, allowing the suite to assert state-code
 * precedence as well as event-kind fallback.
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

/** One raw in-flight owner with an explicit flight fence. */
function flight(
  status: string,
  fields: Record<string, unknown> = {},
): Record<string, unknown> {
  return {
    migration_id: OTHER,
    ordinal: 1n,
    fence_generation: 7n,
    status,
    ...fields,
  };
}

/** The decoded `queries` map of one captured batch request. */
function queriesOf(
  request: Record<string, unknown>,
): Record<string, unknown> {
  const queries = (request.batch as { queries?: unknown } | undefined)
    ?.queries;
  return queries !== undefined && typeof queries === 'object'
    ? (queries as Record<string, unknown>)
    : {};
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

/** Answer the oldest queued request with a single-record batch reply. */
async function answer(
  f: Awaited<ReturnType<typeof fixture>>,
  record: unknown,
): Promise<void> {
  await f.nextRequest();
  // Pre-encode: the typed-reply record must NOT pass through the named
  // adapter (toAdapterResponse would re-key its members).
  f.respondNumeric(encodeDbResponse({
    kind: 'batch',
    response: {
      id: 1,
      // Single-op batch: the numeric wire keys results by slot 0.
      results: { 0: { records: [record] } },
      execution_plan: [],
      execution_time_us: 0,
    },
  } as never));
}

// ── shared local fixtures ───────────────────────────────────────────

/** The typed set under test: two ordered bodies. */
function makeSet(): ApplicationMigrationSet {
  return new ApplicationMigrationSet(
    [
      schemaMigration(M1, 1n, 'create items table', [
        migrationDdl.createTable('mig_items'),
      ]),
      schemaMigration(M2, 2n, 'create items index', [
        migrationDdl.createIndex('mig_items_idx', 'mig_items', [['id']]),
      ]),
    ],
    pinnedDicts('id'),
  );
}

/** Runner over the fixture transport for THIS identity and set. */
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

/** Lowercase-hex of a checksum, for a hand-built attempt token. */
function toHex(bytes: Uint8Array): string {
  let hex = '';
  for (const byte of bytes) {
    hex += byte.toString(16).padStart(2, '0');
  }
  return hex;
}

/**
 * A valid attempt token for the set's ordinal-1 body — the exact shape
 * `applyNext` binds before a send (db, identity, id, ordinal, hex
 * checksum), so `resolveUnknownApply` accepts it without an apply having
 * been sent.
 */
function attemptFor(set: ApplicationMigrationSet): {
  db: string;
  databaseIdentity: string;
  migrationId: string;
  ordinal: bigint;
  checksum: string;
} {
  return {
    db: 'db',
    databaseIdentity: IDENTITY,
    migrationId: M1,
    ordinal: 1n,
    checksum: toHex(set.entries[0]!.checksum),
  };
}

/** Assert the fixture transcript shows ONLY one status query. */
function expectOnlyStatus(f: Awaited<ReturnType<typeof fixture>>): void {
  expect(f.requests).toHaveLength(1);
  expect(countAlias(f.requests, STATUS_ALIAS)).toBe(1);
  expect(countAlias(f.requests, PLAN_ALIAS)).toBe(0);
  expect(countAlias(f.requests, APPLY_ALIAS)).toBe(0);
}

// ── the suite ───────────────────────────────────────────────────────

describe('unresolved journal classification (in_flight_error split)', () => {
  it('planPreflightUsesEventKindAsLegacyFallback', async () => {
    const f = await openFixture();
    const set = makeSet();
    const migrations = runner(f.client, set);

    // A RUNNING other migration without a state code: event-kind fallback
    // classifies it as in_progress.
    const livePromise = migrations.plan('db').then(
      () => {
        throw new Error('plan unexpectedly resolved');
      },
      (e: unknown) => e,
    );
    await answer(
      f,
      statusRecord(IDENTITY, {
        last_applied_ordinal: 0,
        fence_generation: 7n,
        in_flight: flight('started'),
      }),
    );
    const liveError = (await livePromise) as MigrationError;
    expect(liveError).toBeInstanceOf(MigrationError);
    expect(liveError.code).toBe('schema_migration_in_progress');
    expect(liveError.message).toContain('started');
    expect(liveError.message).toContain('holds the fence');
    expectOnlyStatus(f);

    // A FAILED migration without a state code falls back to its event kind:
    // in_doubt with the server's operation index and recorded reason.
    const f2 = await openFixture();
    const migrations2 = runner(f2.client, makeSet());
    const doubtPromise = migrations2.plan('db').then(
      () => {
        throw new Error('plan unexpectedly resolved');
      },
      (e: unknown) => e,
    );
    await answer(
      f2,
      statusRecord(IDENTITY, {
        last_applied_ordinal: 0,
        fence_generation: 7n,
        in_flight: flight('failed', {
          operation_index: 2n,
          in_doubt_reason: { code: 14 },
        }),
      }),
    );
    const doubtError = (await doubtPromise) as MigrationError;
    expect(doubtError.code).toBe('schema_migration_in_doubt');
    expect(doubtError.operationIndex).toBe(2n);
    expect(doubtError.reason).toBe('wal_durability');
    expect(doubtError.message).toBe(
      'migration is in doubt at operation 2: wal_durability',
    );
    expectOnlyStatus(f2);
  });

  it('serverStateCodesOverrideContradictoryEventKinds', async () => {
    const set = makeSet();
    const attempt = attemptFor(set);

    // Code 60 is authoritative over a failed event: it denotes a live
    // admission fence, not the persisted event's uncertainty classification.
    const livePlanFixture = await openFixture();
    const livePlan = runner(livePlanFixture.client, set).plan('db').then(
      () => {
        throw new Error('plan unexpectedly resolved');
      },
      (error: unknown) => error,
    );
    await answer(
      livePlanFixture,
      statusRecord(IDENTITY, {
        last_applied_ordinal: 0,
        fence_generation: 7n,
        error: 'schema_migration_in_progress',
        in_flight: flight('failed', {
          operation_index: 2n,
          in_doubt_reason: { code: 14 },
        }),
      }),
    );
    const liveError = (await livePlan) as MigrationError;
    expect(liveError.code).toBe('schema_migration_in_progress');
    expect(liveError.serverCode).toBe('schema_migration_in_progress');
    expectOnlyStatus(livePlanFixture);

    // A restarted server can retain a started event while reporting code 61;
    // plan must use the state code, not the stale event kind.
    const restartedPlanFixture = await openFixture();
    const restartedPlan = runner(restartedPlanFixture.client, set).plan('db').then(
      () => {
        throw new Error('plan unexpectedly resolved');
      },
      (error: unknown) => error,
    );
    await answer(
      restartedPlanFixture,
      statusRecord(IDENTITY, {
        last_applied_ordinal: 0,
        fence_generation: 7n,
        error: 'schema_migration_in_doubt',
        in_flight: flight('started'),
      }),
    );
    const restartedPlanError = (await restartedPlan) as MigrationError;
    expect(restartedPlanError.code).toBe('schema_migration_in_doubt');
    expect(restartedPlanError.serverCode).toBe('schema_migration_in_doubt');
    expectOnlyStatus(restartedPlanFixture);

    // Code 61 wins over a started event for the matching attempt in
    // resolveUnknownApply, as when a stopped server is reopened.
    const restartedFixture = await openFixture();
    const restarted = runner(restartedFixture.client, set);
    const restartedResolve = restarted.resolveUnknownApply(attempt).then(
      () => {
        throw new Error('resolve unexpectedly resolved');
      },
      (error: unknown) => error,
    );
    await answer(
      restartedFixture,
      statusRecord(IDENTITY, {
        last_applied_ordinal: 0,
        fence_generation: 7n,
        error: 'schema_migration_in_doubt',
        in_flight: flight('started', {
          migration_id: M1,
          operation_index: 1n,
        }),
      }),
    );
    const doubtError = (await restartedResolve) as MigrationError;
    expect(doubtError.code).toBe('schema_migration_in_doubt');
    expect(doubtError.serverCode).toBe('schema_migration_in_doubt');
    expect(doubtError.operationIndex).toBe(1n);
    expect(doubtError.attempt).toEqual(attempt);
    expectOnlyStatus(restartedFixture);

    // The same authoritative classification is used when the owner's
    // event kind looks settled. No apply send follows the one status read.
    const liveResolveFixture = await openFixture();
    const liveResolve = runner(liveResolveFixture.client, set)
      .resolveUnknownApply(attempt)
      .then(
        () => {
          throw new Error('resolve unexpectedly resolved');
        },
        (error: unknown) => error,
      );
    await answer(
      liveResolveFixture,
      statusRecord(IDENTITY, {
        last_applied_ordinal: 0,
        fence_generation: 7n,
        error: 'schema_migration_in_progress',
        in_flight: flight('failed', { migration_id: M1 }),
      }),
    );
    const liveResolveError = (await liveResolve) as MigrationError;
    expect(liveResolveError.code).toBe('schema_migration_in_progress');
    expect(liveResolveError.serverCode).toBe('schema_migration_in_progress');
    expect(liveResolveError.attempt).toEqual(attempt);
    expectOnlyStatus(liveResolveFixture);
  });

  it('applyNextUnmatchedFlightUsesEventKindAsLegacyFallback', async () => {
    const f = await openFixture();
    const set = makeSet();
    const migrations = runner(f.client, set);

    // Unmatched RUNNING flight without a state code: refusal is
    // in_progress and NOTHING beyond the status is sent (no apply).
    const livePromise = migrations.applyNext('db').then(
      () => {
        throw new Error('applyNext unexpectedly resolved');
      },
      (e: unknown) => e,
    );
    await answer(
      f,
      statusRecord(IDENTITY, {
        last_applied_ordinal: 0,
        fence_generation: 7n,
        in_flight: flight('started'),
      }),
    );
    const liveError = (await livePromise) as MigrationError;
    expect(liveError.code).toBe('schema_migration_in_progress');
    expect(liveError.retryable).toBe(false);
    expectOnlyStatus(f);

    // Unmatched FAILED flight without a state code: in_doubt with the
    // server's evidence.
    const f2 = await openFixture();
    const migrations2 = runner(f2.client, makeSet());
    const doubtPromise = migrations2.applyNext('db').then(
      () => {
        throw new Error('applyNext unexpectedly resolved');
      },
      (e: unknown) => e,
    );
    await answer(
      f2,
      statusRecord(IDENTITY, {
        last_applied_ordinal: 0,
        fence_generation: 7n,
        in_flight: flight('in_doubt', {
          ordinal: 1n,
          operation_index: 1n,
          in_doubt_reason: { code: 18 },
        }),
      }),
    );
    const doubtError = (await doubtPromise) as MigrationError;
    expect(doubtError.code).toBe('schema_migration_in_doubt');
    expect(doubtError.operationIndex).toBe(1n);
    expect(doubtError.reason).toBe('wal_outcome_unknown');
    expectOnlyStatus(f2);
  });

  it('resolveUnknownApplyMatchingHeadClassifiesByItsStatus', async () => {
    const f = await openFixture();
    const set = makeSet();
    const migrations = runner(f.client, set);
    const attempt = attemptFor(set);

    // The attempt IS the unresolved head, merely RUNNING: in_progress,
    // with the attempt token attached — never a resend.
    const livePromise = migrations.resolveUnknownApply(attempt).then(
      () => {
        throw new Error('resolve unexpectedly resolved');
      },
      (e: unknown) => e,
    );
    await answer(
      f,
      statusRecord(IDENTITY, {
        last_applied_ordinal: 0,
        fence_generation: 7n,
        in_flight: flight('operation_intent', { migration_id: M1 }),
      }),
    );
    const liveError = (await livePromise) as MigrationError;
    expect(liveError.code).toBe('schema_migration_in_progress');
    expect(liveError.attempt).toEqual(attempt);
    expectOnlyStatus(f);

    // The attempt IS the head, FAILED at operation 3: in_doubt with the
    // server's index and reason plus the attempt token.
    const f2 = await openFixture();
    const migrations2 = runner(f2.client, makeSet());
    const doubtPromise = migrations2.resolveUnknownApply(attempt).then(
      () => {
        throw new Error('resolve unexpectedly resolved');
      },
      (e: unknown) => e,
    );
    await answer(
      f2,
      statusRecord(IDENTITY, {
        last_applied_ordinal: 0,
        fence_generation: 7n,
        in_flight: flight('failed', {
          migration_id: M1,
          operation_index: 3n,
          in_doubt_reason: { code: 10 },
        }),
      }),
    );
    const doubtError = (await doubtPromise) as MigrationError;
    expect(doubtError.code).toBe('schema_migration_in_doubt');
    expect(doubtError.operationIndex).toBe(3n);
    expect(doubtError.reason).toBe('internal');
    expect(doubtError.attempt).toEqual(attempt);
    expectOnlyStatus(f2);
  });

  it('resolveOtherFlightUsesStateCodeUnlessAttemptHasProof', async () => {
    const f = await openFixture();
    const set = makeSet();
    const migrations = runner(f.client, set);
    const attempt = attemptFor(set);

    // A DIFFERENT flight reports code 61 with a stale `started` event and
    // no proof of the attempt: authoritative state is in_doubt.
    const doubtPromise = migrations.resolveUnknownApply(attempt).then(
      () => {
        throw new Error('resolve unexpectedly resolved');
      },
      (e: unknown) => e,
    );
    await answer(
      f,
      statusRecord(IDENTITY, {
        last_applied_ordinal: 0,
        fence_generation: 7n,
        error: 'schema_migration_in_doubt',
        in_flight: flight('started'),
      }),
    );
    const doubtError = (await doubtPromise) as MigrationError;
    expect(doubtError.code).toBe('schema_migration_in_doubt');
    expect(doubtError.serverCode).toBe('schema_migration_in_doubt');
    expectOnlyStatus(f);

    // The explicit code 61 in the DIFFERENT-flight case above is decisive;
    // this code-free settled event retains the legacy unmatched verdict.
    const f2 = await openFixture();
    const migrations2 = runner(f2.client, makeSet());
    const unmatchedPromise = migrations2.resolveUnknownApply(attempt);
    await answer(
      f2,
      statusRecord(IDENTITY, {
        last_applied_ordinal: 0,
        fence_generation: 7n,
        in_flight: flight('recovery_acquired'),
      }),
    );
    expect(await unmatchedPromise).toEqual({
      kind: 'unmatched_unresolved',
      journalOrdinal: 0n,
    });
    expectOnlyStatus(f2);

    // PROOF-FIRST: the attempt's exact entry sits in the valid reported
    // prefix even though a LATER different flight is applied and the server
    // reports either lifecycle code — the proof wins, including over the
    // applied-head validator, and the verdict is applied.
    for (const stateCode of [
      'schema_migration_in_progress',
      'schema_migration_in_doubt',
    ] as const) {
      const f3 = await openFixture();
      const set3 = makeSet();
      const migrations3 = runner(f3.client, set3);
      const checksum1 = set3.entries[0]!.checksum;
      const checksum2 = set3.entries[1]!.checksum;
      const appliedPromise = migrations3.resolveUnknownApply(
        attemptFor(set3),
      );
      await answer(
        f3,
        statusRecord(IDENTITY, {
          last_applied_ordinal: 2n,
          last_applied_id: M2,
          last_applied_checksum: checksum2,
          applied: [
            { id: M1, ordinal: 1n, checksum: checksum1 },
            { id: M2, ordinal: 2n, checksum: checksum2 },
          ],
          fence_generation: 9n,
          error: stateCode,
          in_flight: flight('applied', { ordinal: 2n, migration_id: M2 }),
        }),
      );
      expect(await appliedPromise).toEqual({
        kind: 'applied',
        migrationId: M1,
        ordinal: 1n,
      });
      expect(f3.requests).toHaveLength(1);
      expect(countAlias(f3.requests, STATUS_ALIAS)).toBe(1);
      expect(countAlias(f3.requests, APPLY_ALIAS)).toBe(0);
    }

    // Exact attempt proof must not conceal an applied foreign flight at the
    // same ordinal: its contradictory head shape remains a typed refusal.
    const sameOrdinalFixture = await openFixture();
    const sameOrdinalSet = makeSet();
    const sameOrdinalChecksum = sameOrdinalSet.entries[0]!.checksum;
    const sameOrdinalResolve = runner(sameOrdinalFixture.client, sameOrdinalSet)
      .resolveUnknownApply(attemptFor(sameOrdinalSet))
      .then(
        () => {
          throw new Error('resolve unexpectedly resolved');
        },
        (error: unknown) => error,
      );
    await answer(
      sameOrdinalFixture,
      statusRecord(IDENTITY, {
        last_applied_ordinal: 1n,
        last_applied_id: M1,
        last_applied_checksum: sameOrdinalChecksum,
        applied: [{ id: M1, ordinal: 1n, checksum: sameOrdinalChecksum }],
        fence_generation: 9n,
        error: 'schema_migration_in_doubt',
        in_flight: flight('applied', { ordinal: 1n }),
      }),
    );
    const sameOrdinalError = (await sameOrdinalResolve) as MigrationError;
    expect(sameOrdinalError).toBeInstanceOf(MigrationError);
    expect(sameOrdinalError.code).toBe('shape_mismatch');
    expectOnlyStatus(sameOrdinalFixture);
  });

  it('a real error member classifies state before event fallback', async () => {
    // Sub-case 1: an empty journal reporting the journal-gap error —
    // the real `error` member (key 7) now decodes and maps typed.
    const f = await openFixture();
    const set = makeSet();
    const migrations = runner(f.client, set);
    const gapPromise = migrations.resolveUnknownApply(attemptFor(set)).then(
      () => {
        throw new Error('resolve unexpectedly resolved');
      },
      (e: unknown) => e,
    );
    await answer(
      f,
      statusRecord(IDENTITY, {
        last_applied_ordinal: 0,
        fence_generation: 7n,
        error: 'schema_migration_gap',
      }),
    );
    const gapError = (await gapPromise) as MigrationError;
    expect(gapError).toBeInstanceOf(MigrationError);
    expect(gapError.code).toBe('schema_migration_gap');
    expect(gapError.message).toContain('the server reported a journal error');
    expectOnlyStatus(f);

    // Sub-case 2: code 61 wins over a DIFFERENT flight's started event.
    const f2 = await openFixture();
    const migrations2 = runner(f2.client, makeSet());
    const doubtPromise = migrations2.resolveUnknownApply(attemptFor(set)).then(
      () => {
        throw new Error('resolve unexpectedly resolved');
      },
      (e: unknown) => e,
    );
    await answer(
      f2,
      statusRecord(IDENTITY, {
        last_applied_ordinal: 0,
        fence_generation: 7n,
        error: 'schema_migration_in_doubt',
        in_flight: flight('started'),
      }),
    );
    const doubtError = (await doubtPromise) as MigrationError;
    expect(doubtError.code).toBe('schema_migration_in_doubt');
    expect(doubtError.serverCode).toBe('schema_migration_in_doubt');
    expectOnlyStatus(f2);
  });
});
