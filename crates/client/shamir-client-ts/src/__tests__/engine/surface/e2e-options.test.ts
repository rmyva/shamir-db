/**
 * Builder options and client signing against a real server: get-or-create
 * inserts, tree-wide limits, client-signed gated operations.
 */

import { describe, it, expect, beforeAll, afterAll } from 'vitest';

import type { ShamirClient } from '../../../index.js';
import {
  Batch,
  Query,
  ShamirDbError,
  ddl,
  dropPublication,
  dropValidator,
  listPublications,
  publication,
  replScope,
  write,
} from '../../../index.js';
import {
  HOST,
  SERVER_AVAILABLE,
  connectAdmin,
  startServer,
  uniqueDbName,
  type ServerHandle,
} from '../../e2e-harness.js';

describe.skipIf(!SERVER_AVAILABLE)('e2e client options', () => {
  let server: ServerHandle | null = null;
  let client: ShamirClient;
  let db: string;

  beforeAll(async () => {
    server = await startServer();
    client = await connectAdmin(HOST, server.port);
    db = uniqueDbName('opt');
    await client.execute('default', { id: 1, queries: { mk: ddl.createDb(db) } });
    await client.execute(db, { id: 2, queries: { r: ddl.createRepo('main') } });
    await client.execute(db, { id: 3, queries: { t: ddl.createTable('tags', { repo: 'main' }) } });
    await client.execute(db, {
      id: 4,
      queries: { i: ddl.createIndex('tags_name', 'tags', [['name']], { unique: true }) },
    });
  }, 60_000);

  afterAll(async () => {
    await client?.close();
    await server?.stop();
  });

  it('onConflictSelect returns the existing row and writes nothing', async () => {
    const getOrCreate = () => client.execute(db, Batch.create(1)
      .add('i', write.insert('tags', [{ name: 'gold' }]).onConflictSelect(['name']))
      .build());
    const first = (await getOrCreate()).results['i']!.records[0]!;
    const second = (await getOrCreate()).results['i']!.records[0]!;
    expect(second['_id']).toBe(first['_id']);
    const all = await client.execute(db, Batch.create(2).add('r', Query.from('tags')).build());
    expect(all.results['r']!.records).toHaveLength(1);
  });

  it('a tree-wide limit set by the caller reaches the server', async () => {
    const two = Batch.create(1).add('a', Query.from('tags')).add('b', Query.from('tags'));
    await expect(client.execute(db, two.limits({ max_total_queries: 1 }).build()))
      .rejects.toBeInstanceOf(ShamirDbError);
    const paged = Batch.create(2).add('a', Query.from('tags').limit(5)).limits({ max_page_size: 1 });
    await expect(client.execute(db, paged.build())).rejects.toBeInstanceOf(ShamirDbError);
  });

  it('replication DDL: a publication is created, listed and dropped with a signed op', async () => {
    const source = uniqueDbName('pubsrc');
    await client.execute('default', { id: 1, queries: { mk: ddl.createDb(source) } });
    const name = uniqueDbName('pub');
    await client.execute('default', Batch.create(2).add('p', publication(name, [replScope(source)])).build());
    const listed = async () => JSON.stringify(
      (await client.execute('default', Batch.create(3).add('l', listPublications()).build())).results['l'],
      (_key, value) => (typeof value === 'bigint' ? value.toString() : value),
    );
    expect(await listed()).toContain(name);
    await client.execute('default', Batch.create(4).add('d', dropPublication(client, name)).build());
    expect(await listed()).not.toContain(name);
  });

  it('client-signed gated operations pass the HMAC gate', async () => {
    const batch = Batch.create(1)
      .add('f', client.signOp(db, { drop_function: 'missing', if_exists: true }))
      .add('v', dropValidator('missing', { signer: client, if_exists: true }))
      .build();
    await expect(client.execute(db, batch)).resolves.toBeDefined();
    const nested = client.signOp(db, {
      batch: Batch.create(2).add('d', { drop_function: 'missing', if_exists: true }).build(),
    });
    await expect(client.execute(db, Batch.create(3).add('s', nested).build())).resolves.toBeDefined();
  });
});
