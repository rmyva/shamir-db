/** The client seam: learn before lowering, name the reply after. */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { DictionaryCache, NEVER_ISSUED_FIELD_ID } from '../../dictionary-cache.js';
import { Query } from '../../../../builders/read/query.js';
import { filter } from '../../../../builders/read/filter.js';
import { createCursor } from '../../../../builders/read/cursor.js';
import { insert } from '../../../../builders/write/write.js';
import { Batch } from '../../../../builders/write/batch.js';
import { subscribe } from '../../../../builders/stream/subscribe.js';
import { NumericSession } from '../session.js';
import { ADMIN_MEMBERS, HOLD_MEMBERS, LIST_MEMBERS } from '../service-records.js';
import { ShamirDbError } from '../../../errors.js';
import { cacheWith, execute, fakeServer, INC, wire } from './fixtures.js';

const map = (entries: [bigint, unknown][]) => ({ entries: entries.map(([key, value]) => ({ key, value })) });
const full = (entries: [bigint, unknown][]) => ({ rowKind: 'full', value: map(entries), id: 'abc' });
const slots = (values: unknown[]) => ({
  rowKind: 'projection',
  values: { entries: values.map((value, key) => ({ key, value })) },
});
const admin = (...value: unknown[]) => ({ rowKind: 'result', value });

function batchReply(results: Record<string, unknown>) {
  return async () => ({ kind: 'batch', response: { id: 0, results, execution_plan: [] } }) as Record<string, unknown>;
}

async function run(session: NumericSession, req: object, results: Record<string, unknown>) {
  const reply = await session.send(req, batchReply(results));
  return (reply['response'] as { id: unknown; results: Record<string, any> });
}

describe('NumericSession', () => {
  it('dumps and touches the names of a fresh repository before sending', async () => {
    const cache = new DictionaryCache();
    const server = fakeServer();
    const session = new NumericSession(cache, server);
    const req = execute({
      i: { create_index: 'by_email', table: 't', repo: 'main', fields: [['email']], unique: false, sorted: false },
      r: Query.from('t').where(filter.eq('age', 1)).build(),
    });
    let sent: Record<string, any> | undefined;
    await session.send(req, async (r, absent) => {
      sent = wire(r, cache, absent);
      expect(absent.get('main')).toEqual(new Set(['age']));
      return { kind: 'batch', response: { results: {} } };
    });
    expect(server.log).toEqual(['dump main', 'touch main email']);
    expect(sent!['batch'].scopes).toHaveLength(1);
  });

  it('keeps history metadata fields read-only', async () => {
    const server = fakeServer();
    const session = new NumericSession(new DictionaryCache(), server);
    await session.send(execute({ r: Query.from('log').history({ order: 'asc' }).build() }), batchReply({}));
    expect(server.log).toEqual(['dump main']);
  });

  it('sends synchronously when every name is known', () => {
    const session = new NumericSession(new DictionaryCache(), fakeServer());
    let sent = false;
    void session.send({ op: 'ping' }, async () => {
      sent = true;
      return {};
    });
    expect(sent).toBe(true);
  });

  it('a cursor read with a missing name never touches it', async () => {
    const cache = cacheWith(['age']);
    const server = fakeServer(['age']);
    const session = new NumericSession(cache, server);
    const request = createCursor('app', Query.from('t').where(filter.eq('missing', 1)).build(), 2);
    let lowered: Record<string, any> | undefined;
    let absent: ReadonlySet<string> | undefined;
    await session.send(request, async (req, names) => {
      absent = names.get('main');
      lowered = wire(req, cache, names);
      expect(absent).toEqual(new Set(['missing']));
      return { kind: 'cursor_page', cursor_id: 10, has_more: false, page: { records: [] } };
    });
    expect(server.log).toEqual(['dump main']);
    expect(lowered?.query.where.field).toEqual([NEVER_ISSUED_FIELD_ID]);
    expect(cache.fieldMap('app', 'main')?.getId('missing')).toBeUndefined();
  });

  it('names full and projected rows, restoring the caller id', async () => {
    const session = new NumericSession(new DictionaryCache(), fakeServer(['id', 'name', 'qty']));
    const req = execute({
      all: Query.from('t').build(),
      some: {
        from: 't',
        select: { items: [{ type: 'field', path: ['name'] }, { type: 'count_all', alias: 'n' }], distinct: false },
      },
    }, 'read-1');
    const response = await run(session, req, {
      all: { records: [full([[1n, 'a'], [3n, 2]])] },
      some: { records: [slots(['bob', { f64: 2.5 }])] },
    });
    expect(response.id).toBe('read-1');
    expect(response.results['all'].records).toEqual([{ _id: 'abc', id: 'a', qty: 2 }]);
    expect(response.results['some'].records).toEqual([{ name: 'bob', n: 2.5 }]);
  });

  it('names admin arrays by the producing operation', async () => {
    const session = new NumericSession(new DictionaryCache(), fakeServer());
    const response = await run(session, execute({
      g: { create_group: 'readers' },
      l: { list: 'tables', repo: 'main' },
      d: { drop_db: 'x' },
    }), {
      g: { records: [admin('readers', 3)] },
      l: { records: [admin(['a'], 'main')] },
      d: { records: [admin('x', true)] },
    });
    expect(response.results['g'].records).toEqual([{ created_group: 'readers', group_id: 3 }]);
    expect(response.results['l'].records).toEqual([{ tables: ['a'], repo: 'main' }]);
    expect(response.results['d'].records).toEqual([{ dropped: 'x', existed: true }]);
  });

  it('names admin replies by the table the server and the Rust client use', () => {
    const vectors = JSON.parse(readFileSync(new URL(
      '../../../../../../../../query/shamir-query-types/test-vectors/admin_reply_members.json',
      import.meta.url,
    ), 'utf8')) as { replies: Record<string, string[][]>; journal_hold: string[] };
    const lists = Object.fromEntries(Object.entries(LIST_MEMBERS).map(([key, members]) => [`list_${key}`, [members]]));
    expect({ ...ADMIN_MEMBERS, ...lists }).toEqual(vectors.replies);
    expect(HOLD_MEMBERS).toEqual(vectors.journal_hold);
  });

  it('tells an index that was already there from a new sorted one', async () => {
    const session = new NumericSession(new DictionaryCache(), fakeServer(['age']));
    const index = { create_index: 'by_age', table: 't', repo: 'main', fields: [['age']], sorted: true,
      unique: false, if_not_exists: true };
    const created = await run(session, execute({ i: index }), { i: { records: [admin('by_age', 't', false, true)] } });
    expect(created.results['i'].records).toEqual([
      { created_index: 'by_age', table: 't', unique: false, sorted: true },
    ]);
    const existed = await run(session, execute({ i: index }), {
      i: { records: [admin('by_age', 't', 'main', false, true)] },
    });
    expect(existed.results['i'].records).toEqual([
      { created_index: 'by_age', table: 't', repo: 'main', created: false, existed: true },
    ]);
  });

  it('names typed replies and the field paths of a schema receipt', async () => {
    const session = new NumericSession(new DictionaryCache(), fakeServer(['age']));
    const response = await run(session, execute({
      u: { list: 'users' },
      g: { get_table_schema: 't', repo: 'main' },
    }), {
      u: { records: [{ typedReply: 26, target: 'users', entries: [{ name: 'a', principal64: 5n }] }] },
      g: {
        records: [{
          typedReply: 18, schemaTag: 55, table: 't', repo: 'main', schema_version: 2n,
          schema: [
            { path: [1], type: 'int', min: { variant: 'Int', 0: 0n }, max: null, keyset_safe: false, default: null },
            { path: [1], type: 'int', default: { variant: 'Null' } },
          ],
        }],
      },
    });
    expect(response.results['u'].records).toEqual([{ users: [{ name: 'a', principal64: 5 }] }]);
    expect(response.results['g'].records).toEqual([
      {
        get_table_schema: 't', repo: 'main', schema_version: 2,
        // No default, and the default null: set again, each is what it was.
        schema: [{ path: ['age'], type: 'int', min: 0 }, { path: ['age'], type: 'int', default: null }],
      },
    ]);
  });

  it('names the table of a typed reply after its op', async () => {
    const session = new NumericSession(new DictionaryCache(), fakeServer(['age']));
    const buffer = (op_kind: string) => ({
      records: [{ typedReply: 20, config: { max_entries: 5n }, op_kind, table: 't', repo: 'main' }],
    });
    const response = await run(session, execute({
      set: { set_buffer_config: 't', repo: 'main', config: {} },
      alter: { alter_buffer_config: 't', repo: 'main', patch: {} },
      get: { get_buffer_config: 't', repo: 'main' },
      about: { describe_table: 't', repo: 'main' },
      indexes: { list: 'indexes', table: 't', repo: 'main' },
    }), {
      set: buffer('set'),
      alter: buffer('alter'),
      get: buffer('get'),
      about: { records: [{ typedReply: 25, table: 't', repo: 'main' }] },
      indexes: { records: [{ typedReply: 13, target: 3, indexes: [] }] },
    });
    const config = { max_entries: 5 };
    expect(response.results['set'].records).toEqual([{ set_buffer_config: 't', repo: 'main', config }]);
    expect(response.results['alter'].records).toEqual([{ alter_buffer_config: 't', repo: 'main', config }]);
    expect(response.results['get'].records).toEqual([{ table: 't', repo: 'main', config }]);
    expect(response.results['about'].records).toEqual([{ describe_table: 't', repo: 'main' }]);
    expect(response.results['indexes'].records).toEqual([{ indexes: [], table: 't', repo: 'main' }]);
  });

  it('turns a sub-batch value into aliased results', async () => {
    const session = new NumericSession(new DictionaryCache(), fakeServer(['id']));
    // QueryResult members: 1 = records; a full row is {22: {0: BIN map}}.
    const row = map([[22n, map([[0n, new Uint8Array([0x81, 0xc4, 0x01, 0x01, 0x07])]])]]);
    const response = await run(session, execute({ p: { batch: { id: 1, queries: { found: { from: 't' } } } } }), {
      p: { records: [], value: map([[0n, map([[1n, [row]]])]]) },
    });
    expect(response.results['p'].value.found.records).toEqual([{ id: 7 }]);
  });

  it('a cursor declares its scope and its pages are named', async () => {
    const cache = new DictionaryCache();
    const session = new NumericSession(cache, fakeServer(['qty']));
    let sent: Record<string, any> | undefined;
    const request = createCursor('app', Query.from('items').where(filter.eq('qty', 1)).build(), 2);
    const page = (hasMore: boolean) => ({
      kind: 'cursor_page', cursor_id: 9, has_more: hasMore, page: { records: [full([[1n, 4]])] },
    });
    const first = await session.send(request, async (r) => {
      sent = wire(r, cache);
      return page(true);
    });
    expect(sent!['scopes']).toHaveLength(1);
    const next = await session.send({ op: 'fetch_next', cursor_id: 9 }, async () => page(false));
    for (const reply of [first, next]) {
      expect((reply['page'] as { records: unknown[] }).records).toEqual([{ _id: 'abc', qty: 4 }]);
    }
  });
});

describe('dictionary control ops', () => {
  const refusal = () => Promise.reject(new ShamirDbError('permission_denied', 'refused'));
  const insert = execute({ i: { insert_into: 't', values: [{ age: 1 }] } });

  it.each(['dump', 'touch'] as const)('a refused %s is access_denied for the caller', async (op) => {
    const server = fakeServer();
    server[op] = refusal;
    const session = new NumericSession(new DictionaryCache(), server);
    await expect(session.send(insert, batchReply({}))).rejects.toMatchObject({ code: 'access_denied' });
  });

  it('a caller\'s interner ops answer with names, epoch, entries and mappings', async () => {
    const session = new NumericSession(new DictionaryCache(), fakeServer(['age']));
    const receipt = (kind: number, payload: unknown[]) => ({
      records: [{ typedReply: 21, '0': kind, '1': new Uint8Array(16), '2': 2n, '3': payload }],
    });
    const response = await run(session, execute({
      d: { interner_dump: 'main' },
      t: { interner_touch: 'main', names: ['name'] },
    }), { d: receipt(60, [[1n, 'age']]), t: receipt(61, [2n]) });
    expect(response.results['d'].records[0]).toMatchObject({ interner_dump: 'main', epoch: 2, entries: [[1, 'age']] });
    expect(response.results['t'].records[0]).toMatchObject({ interner_touch: 'main', mappings: [['name', 2]] });
  });
});

describe('NumericSession translating once and remembering refusals', () => {
  it('hands the lowered request on when every name is known', async () => {
    const session = new NumericSession(cacheWith(['age']), fakeServer(['age']));
    let ready: unknown;
    await session.send(execute({ r: Query.from('t').where(filter.eq('age', 1)).build() }), async (_r, _a, lowered) => {
      ready = lowered;
      return { kind: 'batch', response: { results: {} } };
    });
    expect(ready).toBeDefined();
  });

  it('keeps core outcomes on dictionary dumps and respects a refused request outcome', async () => {
    for (const code of ['invalid_request', 'internal']) {
      const session = new NumericSession(new DictionaryCache(), fakeServer());
      const error = Object.assign(new ShamirDbError(code, 'no'), { unknownOutcome: false });
      await expect(session.send(execute({ i: { create_index: 'by_age', table: 't', repo: 'main', fields: [['age']], unique: false, sorted: false } }), async () => {
        throw error;
      })).rejects.toMatchObject({ code, unknownOutcome: false });
    }

    const session = new NumericSession(cacheWith(['age']), fakeServer(['age']));
    const read = execute({ r: Query.from('t').where(filter.eq('age', 1)).build() });
    let sent = 0;
    await expect(session.send(read, async () => {
      sent += 1;
      throw new ShamirDbError('invalid_request', 'server refusal');
    })).rejects.toMatchObject({ code: 'invalid_request' });
    expect(sent).toBe(1);
  });

  it('a refused dump keeps the not-applied outcome on an operation-by-operation write', async () => {
    const server = fakeServer();
    server.dump = async () => {
      throw Object.assign(new ShamirDbError('invalid_request', 'dump refused'), { unknownOutcome: false });
    };
    const session = new NumericSession(new DictionaryCache(), server);
    const two = execute({
      a: { create_index: 'by_age', table: 't', repo: 'main', fields: [['age']], unique: false, sorted: false },
      b: { create_index: 'by_name', table: 't', repo: 'main', fields: [['name']], unique: false, sorted: false },
    });
    await expect(session.send(two, batchReply({}))).rejects.toMatchObject({
      code: 'invalid_request', unknownOutcome: false,
    });
  });

  it('reads, including projections, stay absent in a batch with a writer', async () => {
    const server = fakeServer(['age']);
    const cache = cacheWith(['age']);
    const session = new NumericSession(cache, server);
    const mixed = execute({
      read: Query.from('t').select(['projection_missing', 'age'])
        .where(filter.eq('filter_missing', 1)).build(),
      write: insert('t', { age: 2 }),
    });
    let lowered: Record<string, any> | undefined;
    await session.send(mixed, async (req, absent) => {
      lowered = wire(req, cache, absent);
      expect(absent.get('main')).toEqual(new Set(['filter_missing', 'projection_missing']));
      return { kind: 'batch', response: { results: {} } };
    });
    expect(server.log).toEqual(['dump main']);
    expect(lowered?.batch.queries['0'].op.where.field).toEqual([NEVER_ISSUED_FIELD_ID]);
    expect(lowered?.batch.queries['0'].op.select.items[0].path).toEqual([NEVER_ISSUED_FIELD_ID - 1n]);
    expect(cache.fieldMap('app', 'main')?.getId('filter_missing')).toBeUndefined();
    expect(cache.fieldMap('app', 'main')?.getId('projection_missing')).toBeUndefined();
    expect(cache.fieldMap('app', 'main')?.getId('age')).toBe(1n);
  });

  it('collects a cold dictionary write through the full dependent batch', async () => {
    const cache = new DictionaryCache();
    const server = fakeServer();
    const session = new NumericSession(cache, server);
    const batch = Batch.create('cold-dependent-write')
      .add('marker', Query.from('items').limit(0).build())
      .add('ins', insert('items', [{ sku: 'A1', qty: 1 }]), { after: ['marker'] });
    let lowered: Record<string, any> | undefined;
    await session.send({ op: 'execute', query_version: 5, db: 'app', batch: batch.build() }, async (req) => {
      lowered = wire(req, cache);
      return { kind: 'batch', response: { results: {} } };
    });
    expect(server.log).toEqual(['dump main', 'touch main qty,sku']);
    expect(lowered?.batch.queries['1'].op.records_idmsgpack).toHaveLength(1);
    expect(cache.fieldMap('app', 'main')?.getId('qty')).toBe(1n);
    expect(cache.fieldMap('app', 'main')?.getId('sku')).toBe(2n);
  });

  it('collects query-reference names from a cold dependent insert', async () => {
    const cache = new DictionaryCache();
    const server = fakeServer();
    const session = new NumericSession(cache, server);
    const batch = Batch.create('cold-query-reference')
      .add('marker', Query.from('items').limit(0).build());
    batch.add('insert', insert('items', { owner: filter.queryRef('marker', '[0].sku') }), { after: ['marker'] });
    let lowered: Record<string, any> | undefined;
    await session.send({ op: 'execute', query_version: 5, db: 'app', batch: batch.build() }, async (req) => {
      lowered = wire(req, cache);
      return { kind: 'batch', response: { results: {} } };
    });
    expect(server.log).toEqual(['dump main', 'touch main owner,sku']);
    expect(lowered?.batch.queries['1'].op.records_idmsgpack).toHaveLength(1);
    expect(cache.fieldMap('app', 'main')?.getId('owner')).toBe(1n);
    expect(cache.fieldMap('app', 'main')?.getId('sku')).toBe(2n);
  });

  it('keeps a cold for-each input absent while collecting its nested write', async () => {
    const cache = new DictionaryCache();
    const server = fakeServer();
    const session = new NumericSession(cache, server);
    const batch = Batch.create('cold-loop').add('source', Query.from('items').build());
    batch.forEach(
      'loop',
      batch.handle('source').column('unprojected'),
      'row',
      Batch.create('inner').add('insert', insert('items', { created: filter.param('row') })),
    );
    let absent: ReadonlySet<string> | undefined;
    await session.send({ op: 'execute', query_version: 5, db: 'app', batch: batch.build() }, async (req, names) => {
      absent = names.get('main');
      wire(req, cache, names);
      return { kind: 'batch', response: { results: {} } };
    });
    expect(server.log).toEqual(['dump main', 'touch main created']);
    expect(absent).toEqual(new Set(['unprojected']));
    expect(cache.fieldMap('app', 'main')?.getId('unprojected')).toBeUndefined();
    expect(cache.fieldMap('app', 'main')?.getId('created')).toBe(1n);
  });

  it('keeps a cold sub-batch binding absent while collecting its nested write', async () => {
    const cache = new DictionaryCache();
    const server = fakeServer();
    const session = new NumericSession(cache, server);
    const batch = Batch.create('cold-sub-batch').add('source', Query.from('items').build());
    batch.subBatch(
      'nested',
      Batch.create('inner').add('insert', insert('items', { created: filter.param('bound') })),
      { bind: { bound: batch.handle('source').first().field('unprojected') } },
    );
    let absent: ReadonlySet<string> | undefined;
    await session.send({ op: 'execute', query_version: 5, db: 'app', batch: batch.build() }, async (req, names) => {
      absent = names.get('main');
      wire(req, cache, names);
      return { kind: 'batch', response: { results: {} } };
    });
    expect(server.log).toEqual(['dump main', 'touch main created']);
    expect(absent).toEqual(new Set(['unprojected']));
    expect(cache.fieldMap('app', 'main')?.getId('unprojected')).toBeUndefined();
    expect(cache.fieldMap('app', 'main')?.getId('created')).toBe(1n);
  });

  it.each(['for-each', 'sub-batch'] as const)('keeps a cold source reference absent in a read-only %s', async (shape) => {
    const cache = new DictionaryCache();
    const server = fakeServer();
    const session = new NumericSession(cache, server);
    const batch = Batch.create('cold-read-only').add('source', Query.from('items').build());
    const inner = Batch.create('inner').add('read',
      Query.from('items').where(filter.eq('unprojected', filter.param('row'))));
    if (shape === 'for-each') {
      batch.forEach('nested', batch.handle('source').column('source_only'), 'row', inner);
    } else {
      batch.subBatch('nested', inner, {
        bind: { row: batch.handle('source').first().field('source_only') },
      });
    }

    let absent: ReadonlySet<string> | undefined;
    let lowered: Record<string, any> | undefined;
    await session.send(execute(batch.build().queries), async (req, names) => {
      absent = names.get('main');
      lowered = wire(req, cache, names);
      return { kind: 'batch', response: { results: {} } };
    });
    expect(server.log).toEqual(['dump main']);
    expect(absent).toEqual(new Set(['source_only', 'unprojected']));
    // Unknown names count down in their order: `source_only` has the first id.
    expect(lowered?.batch.queries['1'].op.batch.queries['0'].op.where.field)
      .toEqual([NEVER_ISSUED_FIELD_ID - 1n]);
    expect(cache.fieldMap('app', 'main')?.getId('source_only')).toBeUndefined();
    expect(cache.fieldMap('app', 'main')?.getId('unprojected')).toBeUndefined();
  });

  it('subscription fields are not touched beside a writer', async () => {
    const server = fakeServer(['age']);
    const cache = cacheWith(['age']);
    const session = new NumericSession(cache, server);
    let sent = false;
    await expect(session.send(execute({
      watch: subscribe({ table: 't', where: filter.eq('missing_status', 'paid') }),
      write: insert('t', { brand_new: 2 }),
    }), async () => {
      sent = true;
      return { kind: 'batch', response: { results: {} } };
    })).rejects.toMatchObject({ code: 'unknown_field', field: 'missing_status' });
    expect(server.log).toEqual(['dump main', 'touch main brand_new']);
    expect(sent).toBe(false);
    expect(cache.fieldMap('app', 'main')?.getId('missing_status')).toBeUndefined();
  });

  it('refreshes unknown read and projection names, then leaves them absent', async () => {
    const cache = cacheWith(['age']);
    const server = fakeServer(['age']);
    const session = new NumericSession(cache, server);
    const read = execute({
      r: Query.from('t').select(['missing_projection'])
        .where(filter.eq('missing_filter', 1)).build(),
    });
    let absent: ReadonlySet<string> | undefined;
    await session.send(read, async (_req, names) => {
      absent = names.get('main');
      return { kind: 'batch', response: { results: {} } };
    });
    expect(server.log).toEqual(['dump main']);
    expect(absent).toEqual(new Set(['missing_filter', 'missing_projection']));
    expect(cache.fieldMap('app', 'main')?.getId('missing_filter')).toBeUndefined();
    expect(cache.fieldMap('app', 'main')?.getId('missing_projection')).toBeUndefined();
  });

  it('a write still touches its own name beside a read', async () => {
    const server = fakeServer(['age']);
    const cache = cacheWith(['age']);
    const session = new NumericSession(cache, server);
    await session.send(execute({
      read: Query.from('t').select(['missing_projection'])
        .where(filter.eq('missing_filter', 1)).build(),
      write: insert('t', { brand_new: 2 }),
    }), async (_req, absent) => {
      expect(absent.get('main')).toEqual(new Set(['missing_filter', 'missing_projection']));
      return { kind: 'batch', response: { results: {} } };
    });
    expect(server.log).toEqual(['dump main', 'touch main brand_new']);
    expect(cache.fieldMap('app', 'main')?.getId('brand_new')).toBe(2n);
    expect(cache.fieldMap('app', 'main')?.getId('missing_projection')).toBeUndefined();
  });
  it('reads the dictionary once per request for an absent name, until another writer registers it', async () => {
    const server = fakeServer(['age']);
    const register = server.touch.bind(server);
    server.touch = async (_db, repo, names) => {
      server.log.push(`touch ${repo} ${names.join(',')}`);
      throw new ShamirDbError('access_denied', 'refused');
    };
    const cache = new DictionaryCache();
    const session = new NumericSession(cache, server);
    const read = () => execute({ r: Query.from('t').where(filter.eq('later', 1)).build() });
    const absent: boolean[] = [];
    const send = async (_r: object, names: ReadonlyMap<string, ReadonlySet<string>>) => {
      absent.push(names.get('main')?.has('later') ?? false);
      return { kind: 'batch', response: { results: {} } } as Record<string, unknown>;
    };

    await session.send(read(), send);
    await session.send(read(), send);
    expect(server.log).toEqual(['dump main', 'dump main']);

    await register('app', 'main', ['later'], INC);
    server.log.length = 0;
    await session.send(read(), send);

    expect(server.log).toEqual(['dump main']);
    expect(absent).toEqual([true, true, false]);
  });
});
