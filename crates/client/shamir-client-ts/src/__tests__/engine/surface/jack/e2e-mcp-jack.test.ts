/**
 * The named form against a real server: `toNamedRequest`, the npm client of
 * mcp-jack, the listener, `fromNamedReply`. The connected client asks for the
 * same and has to get the same values.
 */

import * as fs from 'node:fs';

import { afterAll, beforeAll, describe, expect, it } from 'vitest';

import type { BatchResponse, NamedRequest, WriteValue } from '../../../../index.js';
import {
  Batch,
  Query,
  ShamirDbError,
  createCursor,
  dbRequest,
  ddl,
  fetchNext,
  filter,
  float,
  isOutcomeUnknown,
  offlineSigner,
  select,
  toNamedRequest,
  write,
} from '../../../../index.js';
import { FailureRecorder, withFailureDiagnostics } from '../../../connection/support/failure-diagnostics.js';
import { SERVER_AVAILABLE, setupDb } from '../../../e2e-harness.js';
import { startJackServer, type JackAgent, type JackServer } from './agent.js';

// The declared type has no bytes; both clients write them.
const ROWS = [
  {
    id: 1,
    name: 'Ada',
    big: 2n ** 60n,
    bytes: new Uint8Array([0, 1, 255]),
    ratio: 0.5,
    whole: float(5),
    tags: ['a', null, true],
    address: { city: 'Haifa', zip: 3100 },
  },
  { id: 2, name: 'Bob', big: 2n ** 64n - 1n, bytes: new Uint8Array(0), ratio: -1.25, tags: [], address: {} },
  { id: 3, name: 'Ada', big: -7, ratio: null },
] as unknown as WriteValue[];

/** How the client of mcp-jack tells the status of an unsigned answer. */
function told(error: Error & { status?: unknown }): string {
  return `${String(error.status)} ${error.message}`;
}

describe.skipIf(!SERVER_AVAILABLE)('mcp-jack through its npm client', () => {
  let server: JackServer;
  let agent: JackAgent;
  /** Loses its key in the test about that. */
  let dismissed: JackAgent;
  let db: string;

  // A table for each test: none builds on what another has left. The agents are
  // enrolled here, since the server wants a fresh login of the administrator.
  beforeAll(async () => {
    server = await startJackServer();
    agent = await server.agent();
    dismissed = await server.agent();
    db = await setupDb(server.admin, 'jack', ['items', 'pages', 'drafts', 'doomed']);
  }, 180_000);

  afterAll(async () => {
    await server?.stop();
  }, 30_000);

  /** Shows the log of the server when `body` fails. */
  function step(name: string, body: (recorder: FailureRecorder) => Promise<void>): () => Promise<void> {
    return () => {
      const recorder = new FailureRecorder();
      recorder.mark(name);
      return withFailureDiagnostics(recorder, () => server.logs(), () => body(recorder));
    };
  }

  /** The results of a batch over mcp-jack. */
  async function run(batch: Batch): Promise<BatchResponse> {
    const reply = await agent.ask(toNamedRequest(batch, { db }));
    if (reply.kind !== 'batch') throw new Error(`no batch: ${reply.kind}`);
    return reply.response;
  }

  async function refusalOf(request: NamedRequest): Promise<ShamirDbError> {
    try {
      await agent.ask(request);
    } catch (error) {
      if (error instanceof ShamirDbError) return error;
      throw error;
    }
    throw new Error('the request was not refused');
  }

  it('resolves with the reply itself and carries every value there and back', step('values', async (recorder) => {
    const added = await agent.call(toNamedRequest(write.insert('items', ROWS), { db }));
    // `callTool` gives the reply of the server, not the result of the tool around it.
    expect(added).toMatchObject({ kind: 'batch', response: { results: {} } });
    recorder.mark('written');

    const batches: Record<string, () => Batch> = {
      'whole rows': () => Batch.create(1).add('all', Query.from('items').orderByAsc('id')),
      'columns and aggregates': () => Batch.create(1)
        .add('names', Query.from('items').select([select.field('name'), select.field(['address', 'city'], 'town')])
          .orderByAsc('id'))
        .add('count', Query.from('items').select([select.countAll('n')])),
      'a read that needs another': () => Batch.create(1)
        .add('first', Query.from('items').where(filter.eq('id', 1)))
        .add('same_name', Query.from('items')
          .where(filter.eq('name', filter.queryRef('@first', '[0].name'))).orderByAsc('id')),
    };
    for (const [name, batch] of Object.entries(batches)) {
      const named = await run(batch());
      const connected = await server.admin.execute(db, batch().build());
      const records = ({ results }: BatchResponse) =>
        Object.fromEntries(Object.entries(results).map(([alias, result]) => [alias, result.records]));
      expect(records(named), name).toEqual(records(connected));
      recorder.mark(`compared: ${name}`);
    }
    const rows = (await run(batches['whole rows']!())).results['all']!.records;
    expect(rows).toHaveLength(3);
    expect(rows[0]).toMatchObject({ big: 2n ** 60n, bytes: new Uint8Array([0, 1, 255]), whole: 5 });
    expect(rows[1]).toMatchObject({ big: 2n ** 64n - 1n });
  }), 60_000);

  it('reads on in a cursor and commits a transaction', step('state between requests', async (recorder) => {
    await run(Batch.create(1).add('rows', write.insert('pages', [{ id: 1 }, { id: 2 }, { id: 3 }])));
    const open = Query.from('pages').orderByAsc('id');
    const connected: unknown[] = [];
    for await (const row of server.admin.streamCursor(db, open, 2)) connected.push(row);
    let page = await agent.ask(toNamedRequest(createCursor(db, open, 2)));
    const named: unknown[] = [];
    while (page.kind === 'cursor_page') {
      named.push(...page.page.records);
      if (!page.has_more) break;
      page = await agent.ask(toNamedRequest(fetchNext(page.cursor_id)));
    }
    expect(named).toEqual(connected);
    expect(named).toHaveLength(3);
    recorder.mark('read by pages');

    const opened = await agent.ask(toNamedRequest(dbRequest.txBegin(db)));
    if (opened.kind !== 'tx_opened') throw new Error(`no transaction: ${opened.kind}`);
    const add = write.insert('pages', { id: 4, name: 'Eve' });
    await agent.ask(toNamedRequest(dbRequest.txExecute(db, opened.tx_handle, add)));
    const committed = await agent.ask(toNamedRequest(dbRequest.txCommit(db, opened.tx_handle)));
    expect(committed).toMatchObject({ kind: 'tx_committed', transaction: { status: 'committed' } });
    const eve = Batch.create(1).add('eve', Query.from('pages').where(filter.eq('id', 4)));
    expect((await server.admin.execute(db, eve.build())).results['eve']!.records).toHaveLength(1);
  }), 60_000);

  it('tells of each refusal what it left', step('outcomes', async (recorder) => {
    // Nothing of it ran.
    const drop = ddl.dropTable(offlineSigner, db, 'main', 'drafts');
    const unconfirmed = await refusalOf(toNamedRequest(drop, { db }));
    expect(unconfirmed).toMatchObject({ code: 'hmac_required', outcome: 'not_applied', retryable: false });
    expect(unconfirmed.detail).toContain('drop_table');
    expect(isOutcomeUnknown(unconfirmed)).toBe(false);
    recorder.mark('not_applied');

    // All of it ran, only its reply is too large.
    const text = 'x'.repeat(20_000);
    const large = Batch.create(1)
      .add('add', write.insert('drafts', { id: 1, text }))
      .add('back', Query.from('drafts'), { after: ['add'] });
    const applied = await refusalOf(toNamedRequest(large, { db }));
    expect(applied).toMatchObject({ code: 'result_too_large', outcome: 'applied', retryable: false });
    expect(applied.reply?.['request_id']).toBeTypeOf('number');
    expect(isOutcomeUnknown(applied)).toBe(false);
    const count = Batch.create(1).add('count', Query.from('drafts').select([select.countAll('n')]));
    expect((await run(count)).results['count']!.records).toMatchObject([{ n: 1 }]);
    recorder.mark('applied');

    // Nobody knows: it can be the second try of a commit whose reply was lost.
    const unknown = await refusalOf(toNamedRequest(dbRequest.txCommit(db, 4711)));
    expect(unknown).toMatchObject({ code: 'tx_not_found', outcome: 'unknown', retryable: false });
    expect(isOutcomeUnknown(unknown)).toBe(true);
  }), 60_000);

  it('runs a destructive operation that is confirmed', step('confirmation', async () => {
    const drop = ddl.dropTable(offlineSigner, db, 'main', 'doomed');
    const reply = await agent.ask(toNamedRequest(drop, { db, confirm: true }));
    expect(reply.kind).toBe('batch');
    const read = Batch.create(1).add('gone', Query.from('doomed')).build();
    await expect(server.admin.execute(db, read)).rejects.toMatchObject({ code: 'unknown_table' });
  }), 60_000);

  it('gives no reply to a revoked key', step('revocation', async (recorder) => {
    const ping = toNamedRequest(dbRequest.ping());
    expect(await dismissed.ask(ping)).toEqual({ kind: 'pong' });
    await server.admin.revokeAuthKey(dismissed.kid);
    recorder.mark('revoked');
    const error = await dismissed.call(ping).then(() => undefined, (reason: unknown) => reason);
    expect(error).toBeInstanceOf(Error);
    // An exception of the client of mcp-jack is no answer of the database.
    expect(error).not.toBeInstanceOf(ShamirDbError);
    expect(told(error as Error)).toMatch(/\b401\b/);
    // The server was there, and refused this key only.
    expect(await agent.ask(ping)).toEqual({ kind: 'pong' });
    const alive = Batch.create(1).add('all', Query.from('pages')).build();
    expect((await server.admin.execute(db, alive)).results['all']).toBeDefined();
  }), 60_000);
});

describe('the package mcp-jack', () => {
  it('is for the tests only', () => {
    const manifest = fs.readFileSync(new URL('../../../../../package.json', import.meta.url), 'utf8');
    const { devDependencies, ...published } = JSON.parse(manifest) as Record<string, unknown>;
    expect(devDependencies).toHaveProperty('mcp-jack');
    expect(JSON.stringify(published)).not.toContain('mcp-jack');
  });
});
