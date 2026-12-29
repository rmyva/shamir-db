import { afterEach, describe, expect, it } from 'vitest';

import { fixture } from '../../../../../visibility/__tests__/fixture.js';
import { encodeDbResponse } from '../../../../../support/wire-dict/root/response.js';
import { ApplicationMigrationClient } from '../client.js';
import { MigrationError } from '../error.js';
import { ApplicationMigrationSet, type MigrationSetEntry } from '../../canonical/set.js';
import { MigrationDictionaries, PinnedFieldDictionary } from '../../canonical/dictionary.js';
import { migrationDdl, schemaMigration } from '../../model/index.js';

const IDENTITY = '1111111111111111';
const HEAD = 'ts-applied-tail-head';
const NEXT = 'ts-applied-tail-next';
const OTHER = 'ts-applied-tail-other';
const STATUS = 'application_schema_status';
const APPLY = 'apply_application_schema_migration';
type Fixture = Awaited<ReturnType<typeof fixture>>;
const clients: Fixture['client'][] = [];

afterEach(async () => {
  for (const client of clients.splice(0)) await client.close();
});

async function open(ids: string[]) {
  const dictionaries = new MigrationDictionaries().pin(
    'main', PinnedFieldDictionary.fromPairs([[1n, 'id']]),
  );
  const set = new ApplicationMigrationSet(
    ids.map((id, index) => schemaMigration(id, BigInt(index + 1), id, [
      migrationDdl.createTable(`table_${index}`),
    ])),
    dictionaries,
  );
  const f = await fixture();
  clients.push(f.client);
  const client = new ApplicationMigrationClient(f.client, { database_identity: IDENTITY }, set);
  return { f, client, entries: set.entries };
}

function journal(prefix: readonly MigrationSetEntry[]) {
  const head = prefix[prefix.length - 1]!;
  return {
    typedReply: 7,
    protocol_version: 1,
    target: { database_identity: IDENTITY },
    last_applied_id: head.body.metadata.id,
    last_applied_ordinal: head.ordinal,
    last_applied_checksum: head.checksum,
    checksum_validation: 'valid',
    fence_generation: 12,
    applied: prefix.map(({ body, ordinal, checksum }) => ({ id: body.metadata.id, ordinal, checksum })),
  };
}

function pending(prefix: readonly MigrationSetEntry[]) {
  const status = journal(prefix);
  return {
    ...status,
    in_flight: {
      migration_id: status.last_applied_id,
      ordinal: status.last_applied_ordinal,
      fence_generation: 11,
      status: 'applied',
    },
    error: 'schema_migration_in_doubt',
  };
}

function operation(request: Record<string, unknown>) {
  const { queries } = request.batch as { queries: Record<string, { op: {
    variant: string;
    application_schema: Record<string, unknown>;
  } }> };
  expect(Object.keys(queries)).toEqual(['0']);
  expect(queries['0']!.op.variant).toBe('application_schema');
  return queries['0']!.op.application_schema;
}

async function answer(f: Fixture, variant: string, record: unknown) {
  const sent = operation(await f.nextRequest());
  expect(sent.variant).toBe(variant);
  f.respondNumeric(encodeDbResponse({
    kind: 'batch',
    response: {
      id: 1,
      results: { 0: { records: [record] } },
      execution_plan: [],
      execution_time_us: 0,
    },
  } as never));
  return sent;
}

async function answerApply(
  f: Fixture, entry: MigrationSetEntry, previous: MigrationSetEntry | undefined,
  generation: number, acquired: number,
) {
  const id = entry.body.metadata.id;
  const sent = await answer(f, APPLY, {
    typedReply: 5,
    protocol_version: 1,
    migration_id: id,
    ordinal: entry.ordinal,
    checksum: entry.checksum,
    status: 'applied',
    fence_generation: acquired,
  });
  expect(BigInt(sent.expected_fence_generation as number | bigint)).toBe(BigInt(generation));
  const predecessor = sent.expected_predecessor as {
    migration_id?: string | null; ordinal: number | bigint; checksum: ArrayLike<number>;
  };
  expect(predecessor.migration_id ?? undefined).toBe(previous?.body.metadata.id);
  expect(BigInt(predecessor.ordinal)).toBe(previous?.ordinal ?? 0n);
  expect(Uint8Array.from(predecessor.checksum)).toEqual(previous?.checksum ?? new Uint8Array(32));
  const migration = sent.migration as {
    metadata: { id: string; ordinal: number | bigint }; checksum: ArrayLike<number>; operations: unknown[];
  };
  expect(migration.metadata.id).toBe(id);
  expect(BigInt(migration.metadata.ordinal)).toBe(entry.ordinal);
  expect(Uint8Array.from(migration.checksum)).toEqual(entry.checksum);
  expect(migration.operations).toHaveLength(entry.body.operations.length);
}

describe('Applied-tail release retry', () => {
  for (const ids of [[HEAD], [HEAD, NEXT], [OTHER, HEAD], [OTHER, HEAD, NEXT]]) {
    it(`retries only the verified head in ${ids.join(', ')}`, async () => {
      const { f, client, entries } = await open(ids);
      const index = ids.indexOf(HEAD);
      const prefix = entries.slice(0, index + 1);
      const head = entries[index]!;
      const retry = client.applyNext('db');
      await answer(f, STATUS, pending(prefix));
      await answerApply(f, head, entries[index - 1], 11, 11);
      expect((await retry).migration_id).toBe(HEAD);
      expect(f.requests).toHaveLength(2);

      const successor = entries[index + 1];
      if (successor !== undefined) {
        const next = client.applyNext('db');
        await answer(f, STATUS, journal(prefix));
        await answerApply(f, successor, head, 12, 13);
        expect((await next).migration_id).toBe(NEXT);
        expect(f.requests.map(request => operation(request).variant)).toEqual([STATUS, APPLY, STATUS, APPLY]);
      }
    });
  }

  for (const changes of [
    { migration_id: OTHER }, { ordinal: 2n }, { ordinal: 0n },
    { migration_id: NEXT, ordinal: 2n }, { fence_generation: 0 },
  ]) {
    it(`refuses contradictory flight ${Object.entries(changes).join(' ')}`, async () => {
      const { f, client, entries } = await open([HEAD, NEXT]);
      const status = pending(entries.slice(0, 1));
      const refused = expect(client.applyNext('db')).rejects.toMatchObject({ code: 'shape_mismatch' });
      await answer(f, STATUS, { ...status, in_flight: { ...status.in_flight, ...changes } });
      await refused;
      expect(f.requests).toHaveLength(1);
    });
  }

  it('refuses earlier prefix drift even when the applied head matches', async () => {
    const { f, client, entries } = await open([OTHER, HEAD]);
    const status = pending(entries);
    status.applied[0]!.checksum = new Uint8Array(32);
    const refused = expect(client.applyNext('db')).rejects.toMatchObject({ code: 'drift' });
    await answer(f, STATUS, status);
    await refused;
    expect(f.requests).toHaveLength(1);
  });

  it('plan and resolution read only status and direct the caller to applyNext', async () => {
    const { f, client, entries } = await open([HEAD, NEXT]);
    const status = pending(entries.slice(0, 1));
    const attempt = {
      db: 'db', databaseIdentity: IDENTITY, migrationId: HEAD, ordinal: 1n,
      checksum: Array.from(entries[0]!.checksum, b => b.toString(16).padStart(2, '0')).join(''),
    };
    const expected = {
      code: 'schema_migration_in_doubt', reason: expect.stringContaining('applyNext'),
    };
    const plan = client.plan('db').catch((error: unknown) => error);
    await answer(f, STATUS, status);
    expect(await plan).toBeInstanceOf(MigrationError);
    expect(await plan).toMatchObject(expected);
    const resolve = client.resolveUnknownApply(attempt).catch((error: unknown) => error);
    await answer(f, STATUS, status);
    expect(await resolve).toBeInstanceOf(MigrationError);
    expect(await resolve).toMatchObject({ ...expected, attempt });
    expect(f.requests).toHaveLength(2);
  });

  it('keeps the refusal of a run that still holds the fence', async () => {
    const { f, client, entries } = await open([HEAD, NEXT]);
    const status = { ...pending(entries.slice(0, 1)), error: 'schema_migration_in_progress' };
    const attempt = {
      db: 'db', databaseIdentity: IDENTITY, migrationId: HEAD, ordinal: 1n,
      checksum: Array.from(entries[0]!.checksum, b => b.toString(16).padStart(2, '0')).join(''),
    };
    for (const call of [
      () => client.plan('db'),
      () => client.applyNext('db'),
      () => client.resolveUnknownApply(attempt),
    ]) {
      const refused = expect(call()).rejects.toMatchObject({ code: 'schema_migration_in_progress' });
      await answer(f, STATUS, status);
      await refused;
    }
    expect(f.requests).toHaveLength(3);
    const resolved = client.resolveUnknownApply(attempt).catch((error: unknown) => error);
    await answer(f, STATUS, status);
    expect(await resolved).toMatchObject({ code: 'schema_migration_in_progress', attempt });
    // What is applied stays proven while the run holds the fence.
    const reported = client.status('db');
    await answer(f, STATUS, status);
    expect(await reported).toMatchObject({
      coverage: { kind: 'verified' }, server_error: 'schema_migration_in_progress',
    });
  });

  it('a finished set reports a held fence', async () => {
    const { f, client, entries } = await open([HEAD]);
    const doubtful = { ...journal(entries), error: 'schema_migration_in_doubt' };
    const foreign = {
      ...doubtful,
      in_flight: { migration_id: NEXT, ordinal: 2n, fence_generation: 13, status: 'in_doubt' },
    };
    for (const status of [doubtful, foreign]) {
      const refused = expect(client.applyNext('db')).rejects.toMatchObject({
        code: 'schema_migration_in_doubt',
      });
      await answer(f, STATUS, status);
      await refused;
    }
    expect(f.requests).toHaveLength(2);
  });
});
