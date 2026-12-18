import { afterEach, describe, expect, it } from 'vitest';
import { decodeDbRequest } from '../../core/support/wire-dict/root/request.js';
import { WireWriter } from '../../core/support/wire-dict/primitives/writer.js';
import type { WireValue } from '../../core/support/wire-dict/primitives/reader.js';
import { decodeDbReply, deriveGrantExpectations } from '../../core/support/wire-dict/adapters/impl/c4d/bridge/db-bridge.js';
import { Batch } from '../../core/builders/write/batch.js';
import { subscribe } from '../../core/builders/stream/subscribe.js';
import { Query } from '../../core/builders/read/query.js';
import { ApiToken } from '../api-token.js';
import { createTokenHttpClient, createTokenOperations } from '../token-client.js';
import type { TokenPlatform, TokenHttpResponse } from '../../platform/token/types.js';
import type { BatchOpInput } from '../../core/types/write/batch.js';
import { VisibilityError } from '../../core/visibility/errors.js';

const token = ApiToken.from(`shk1.${'A'.repeat(21)}A.${'A'.repeat(42)}A`);
function bytesOf(value: WireValue): Uint8Array {
  const writer = new WireWriter();
  writer.writeValue(value);
  return writer.finish();
}
function numericBatchResponse(): Uint8Array {
  // DbResponse::Batch is root variant 3 whose single member (index 0) is the
  // BatchResponse map: id=0, results=1, execution_plan=2, execution_time_us=4.
  // Slot 0 re-keys back to the request's alias (TokenHttpDb.run/rows read).
  return bytesOf({ entries: [{ key: 3, value: { entries: [{ key: 0, value: { entries: [{ key: 0, value: 1 }, { key: 1, value: { entries: [{ key: 0, value: { entries: [{ key: 1, value: [{ entries: [{ key: 'name', value: 'ok' }] }] }] } }] } }, { key: 2, value: [] }, { key: 4, value: 2 }] } }] } }] });
}
function numericSubscribeReply(): Uint8Array {
  // Same Batch wrapper with a granted subscribe slot for the `live` alias
  // (op slot 0, zero-based per body):
  // QueryResult.records (index 1) empty plus the grant result variant 9
  // ({0: granted, 1: sources_count, 2: sub id}).
  return bytesOf({ entries: [{ key: 3, value: { entries: [{ key: 0, value: { entries: [{ key: 0, value: 1 }, { key: 1, value: { entries: [{ key: 0, value: { entries: [{ key: 1, value: [] }, { key: 4, value: { entries: [{ key: 9, value: { entries: [{ key: 0, value: true }, { key: 1, value: 1 }, { key: 2, value: 7 }] } }] } }] } }] } }, { key: 2, value: [] }, { key: 4, value: 2 }] } }] } }] });
}
function numericVisibility(version: bigint): Uint8Array {
  return bytesOf({ entries: [{ key: 1, value: { entries: [{ key: 0, value: version }, { key: 1, value: 0 }] } }] });
}
function numericVisibilityTimeout(): Uint8Array {
  return bytesOf({ entries: [{ key: 2, value: { entries: [{ key: 0, value: 'as_of_visibility_timeout' }, { key: 1, value: 'peer secret' }, { key: 2, value: 12n }, { key: 3, value: 9n }, { key: 4, value: 10n }] } }] });
}
function numericVisibilityUnknownState(): Uint8Array {
  return bytesOf({ entries: [{ key: 1, value: { entries: [{ key: 0, value: 3n }, { key: 1, value: 5 }] } }] });
}
function numericDdlStatus(status: WireValue): Uint8Array {
  return bytesOf({ entries: [{ key: 24, value: { entries: [{ key: 0, value: status }] } }] });
}
function emptyStatus(): WireValue {
  return { entries: [] };
}
function ddlStatus(id: string, kind: number, kindFields: WireValue, state: WireValue): WireValue {
  return { entries: [{ key: 0, value: id }, { key: 1, value: { entries: [{ key: kind, value: kindFields }] } }, { key: 2, value: state }] };
}
const ddlOpId = '1111111111111111';
const clients: Array<{ close(): Promise<void> }> = [];
afterEach(async () => { await Promise.all(clients.splice(0).map((client) => client.close())); });
function harness(responses: Uint8Array[] = []) {
  const requests: Array<{ url: URL; method: string; body?: unknown; headers: Readonly<Record<string,string>> }> = [];
  const platform: TokenPlatform = {
    runtime: 'node',
    requestHttp: async (url, _token, init) => {
      const wireRequest = init.body === undefined ? undefined : decodeDbRequest(init.body) as Record<string, unknown>;
      requests.push({ url, method: init.method, ...(wireRequest === undefined ? {} : { body: wireRequest }), headers: init.headers });
      const body = init.method === 'GET' ? bytesOf(0) : responses.length > 0 ? responses.shift() as Uint8Array : numericBatchResponse();
      const response: TokenHttpResponse = { status: 200, headers: { get: (name) => name.toLowerCase() === 'content-type' ? 'application/msgpack' : null }, body };
      return response;
    }, async openTokenSocket() { throw new Error('unexpected socket open'); }, async close() {},
  };
  const options = { auth: 'token' as const, channel: 'http' as const, token, url: 'https://example.test', requestTimeoutMs: 1234 };
  const client = createTokenHttpClient(options, (got) => { expect(got.url).toBe('https://example.test/'); return platform; });
  clients.push(client);
  return { client, requests };
}
const request = () => Batch.create().add('read', Query.from('items')).build();

 describe('Token HTTP client', () => {
  it('pings and executes through one POST with builder batch and normalized URL', async () => {
    const { client, requests } = harness();
    expect(await client.ping()).toEqual({ kind: 'pong' });
    await client.executeWithTouch('db', request());
    expect(requests).toHaveLength(2);
    expect(requests[0]?.method).toBe('GET');
    expect(requests[1]?.url.href).toBe('https://example.test/shamir/v1/request');
    expect(requests[1]?.method).toBe('POST');
    expect(Object.keys((requests[1]?.body as Record<string, { queries: Record<string, unknown> }>).batch.queries)).toEqual(['0']);
    expect(requests[1]?.headers['Content-Type']).toBe('application/msgpack');
  });
  it('places normalized visibility waits on execute requests and supports bounded bigint versions', async () => {
    const { client, requests } = harness([numericBatchResponse(), numericVisibility(9007199254740991n)]);
    const originalBatch = request();
    await client.execute('db', originalBatch, { mode: 'bounded', timeout_ms: 10 });
    const executeWire = requests[0]?.body as Record<string, { visibility_wait?: unknown }>;
    expect(executeWire.batch.visibility_wait).toEqual({ variant: 'bounded', timeout_ms: 10 });
    expect(originalBatch).not.toHaveProperty('visibility_wait');
    await expect(client.waitForVisibility('db', 'repo', 9007199254740991n, { mode: 'bounded', timeout_ms: 10 })).resolves.toEqual({ state: 'visible' });
    expect((requests[1]?.body as Record<string, unknown>).version).toBe(9007199254740991);
    expect((requests[1]?.body as Record<string, unknown>).visibility_wait).toEqual({ variant: 'bounded', timeout_ms: 10 });
  });
  it('preserves structured visibility errors through execute and visibility waits', async () => {
    const structuredTimeout = numericVisibilityTimeout();
    const { client } = harness([structuredTimeout, structuredTimeout]);
    const assertVisibilityTimeout = (error: unknown) => {
      expect(error).toBeInstanceOf(VisibilityError);
      expect(error).toMatchObject({
        code: 'as_of_visibility_timeout',
        requested: 12n,
        visible_through: 9n,
        blocking_version: 10n,
        detail: 'Visibility wait timed out',
      });
      expect(String(error)).not.toContain('peer secret');
    };

    const executeRejection = client.execute('db', request(), { mode: 'bounded', timeout_ms: 10 });
    await expect(executeRejection).rejects.toBeInstanceOf(VisibilityError);
    try {
      await executeRejection;
    } catch (error: unknown) {
      assertVisibilityTimeout(error);
    }
    const visibilityRejection = client.waitForVisibility('db', 'repo', 12n, { mode: 'bounded', timeout_ms: 10 });
    await expect(visibilityRejection).rejects.toBeInstanceOf(VisibilityError);
    try {
      await visibilityRejection;
    } catch (error: unknown) {
      assertVisibilityTimeout(error);
    }
  });
  it('allows builder transactions and forwards db helpers through bound executions', async () => {
    const { client, requests } = harness();
    const db = client.db('db');
    const tx = Batch.create().transactional().add('read', Query.from('items')).build();
    await db.execute(tx);
    await db.run(Query.from('items'));
    await db.rows(Query.from('items'));
    await db.query('items').rows();
    await db.withRepo('repo', 'items').rows();
    expect(requests).toHaveLength(5);
    expect(requests.every((request) => request.method === 'POST')).toBe(true);
    const txWire = requests[0]?.body as { op: string; query_version: number; batch: { transactional: boolean } };
    expect(txWire.op).toBe('execute');
    expect(txWire.query_version).toBe(4);
    expect(txWire.batch.transactional).toBe(true);
    expect(requests.slice(1).every((request) => (request.body as { op: string }).op === 'execute')).toBe(true);
    expect(requests.slice(1).every((request) => Object.keys((request.body as { batch: { queries: Record<string, unknown> } }).batch.queries).length > 0)).toBe(true);
  });
  it('accepts nested for-each and sub-batch operations', async () => {
    const { client, requests } = harness();
    const inner = Batch.create().add('read', Query.from('items').whereEq('active', true));
    const batch = Batch.create().add('source', Query.from('items'))
      .subBatch('nested', inner)
      .forEach('loop', [{ $query: 'source' }], 'row', inner).build();
    await client.execute('db', batch);
    const wire = requests[0]?.body as { batch: { queries: Record<string, Record<string, unknown>> } };
    // Lowered entries are keyed by their zero-based op slots.
    const [nestedSlot, loopSlot] = Object.keys(wire.batch.queries);
    expect((wire.batch.queries[nestedSlot]?.op as Record<string, unknown>).variant).toBe('batch');
    expect((wire.batch.queries[nestedSlot]?.op as Record<string, unknown>).batch).toBeDefined();
    expect((wire.batch.queries[loopSlot]?.op as Record<string, unknown>).variant).toBe('for_each');
    // The adapter ForEachOp member is `batch` (the public builder calls it
    // `for_each`); the captured request is the decoded numeric wire form.
    expect((wire.batch.queries[loopSlot]?.op as Record<string, unknown>).batch).toBeDefined();
    expect(((wire.batch.queries[loopSlot]?.op as Record<string, unknown>).batch as Record<string, unknown>).queries).toBeDefined();
    expect((wire.batch.queries[loopSlot]?.op as Record<string, unknown>).bind_row).toBe(0);
  });
  it('rejects nested and wire-only token operations with exact errors before sending', async () => {
    const { client, requests } = harness();
    const denied = (op: BatchOpInput, code: string) => expect(client.execute('db', Batch.create().add('bad', op).build())).rejects.toMatchObject({ code });
    const nested = (op: BatchOpInput) => Batch.create().add('source', Query.from('items')).subBatch('nested', Batch.create().add('bad', op)).build();
    const nestedForEach = (op: BatchOpInput) => Batch.create().add('source', Query.from('items')).forEach('loop', [{ $query: 'source' }], 'row', Batch.create().add('bad', op)).build();
    await denied({ admin: {} } as unknown as BatchOpInput, 'token_request_denied');
    for (const batch of [nested({ list: 'databases' } as unknown as BatchOpInput), nestedForEach({ list: 'databases' } as unknown as BatchOpInput)]) {
      await expect(client.execute('db', batch)).rejects.toMatchObject({ code: 'token_request_denied' });
    }
    await denied({ subscribe: {} } as unknown as BatchOpInput, 'not_supported_over_rest');
    await denied({ unsubscribe: {} } as unknown as BatchOpInput, 'not_supported_over_rest');
    await expect(client.execute('db', nested({ subscribe: {} } as unknown as BatchOpInput))).rejects.toMatchObject({ code: 'not_supported_over_rest' });
    await expect(client.execute('db', nested({ unsubscribe: {} } as unknown as BatchOpInput))).rejects.toMatchObject({ code: 'not_supported_over_rest' });
    await denied({ create_cursor: {} } as unknown as BatchOpInput, 'not_supported_over_rest');
    await denied({ unknown: {}, from: 'items' } as unknown as BatchOpInput, 'token_request_denied');
    await denied({ insert_into: 'items', values: [{}], records_idmsgpack: [new Uint8Array()] } as unknown as BatchOpInput, 'token_request_denied');
    await expect(client.execute('db', { ...request(), result_encoding: 'id' })).rejects.toMatchObject({ code: 'token_request_denied' });
    await expect(client.execute('db', Batch.create().subBatch('nested', { ...request(), interner_epochs: {} }).build())).rejects.toMatchObject({ code: 'token_request_denied' });
    expect(requests).toHaveLength(0);
  });
  it('reads DDL status and normalizes tagged state', async () => {
    const { client, requests } = harness([
      numericDdlStatus(null),
      numericDdlStatus(ddlStatus(ddlOpId, 0, { entries: [{ key: 0, value: 'idx' }, { key: 1, value: 'items' }] }, 0)),
    ]);
    await expect(client.getDdlOpStatus('db', 'r', 't', 'op')).resolves.toBeNull();
    await expect(client.getDdlOpStatus('db', 'r', 't', 'op')).resolves.toMatchObject({ op_id: ddlOpId, state: { kind: 'in_progress' } });
    expect(requests.every((request) => (request.body as { op: string }).op === 'get_ddl_op_status')).toBe(true);
  });
  it('normalizes DDL state timestamps and rejects malformed required fields', async () => {
    const { client } = harness([
      numericDdlStatus(ddlStatus(ddlOpId, 0, { entries: [{ key: 0, value: 'idx' }, { key: 1, value: 'items' }] }, 0)),
      numericDdlStatus(ddlStatus(ddlOpId, 7, { entries: [{ key: 0, value: 'fixture' }] }, { entries: [{ key: 1, value: { entries: [{ key: 0, value: 9007199254740991n }] } }] })),
      numericDdlStatus(ddlStatus(ddlOpId, 6, { entries: [{ key: 0, value: 'idx' }] }, { entries: [{ key: 3, value: { entries: [{ key: 0, value: 'failure' }] } }] })),
      numericDdlStatus(ddlStatus(ddlOpId, 0, { entries: [{ key: 0, value: 'idx' }] }, 0)),
      numericDdlStatus(ddlStatus(ddlOpId, 7, { entries: [{ key: 0, value: 'fixture' }] }, { entries: [{ key: 1, value: { entries: [{ key: 0, value: 9007199254740992n }] } }] })),
    ]);
    await expect(client.getDdlOpStatus('db', 'r', 't', 'one')).resolves.toMatchObject({ kind: { kind: 'create_hash_index', index_name: 'idx', table_name: 'items' }, state: { kind: 'in_progress' } });
    await expect(client.getDdlOpStatus('db', 'r', 't', 'two')).resolves.toMatchObject({ state: { kind: 'succeeded', completed_at: 9007199254740991 } });
    await expect(client.getDdlOpStatus('db', 'r', 't', 'three')).resolves.toMatchObject({ kind: { kind: 'drop_index2' }, state: { kind: 'failed', detail: 'failure' } });
    await expect(client.getDdlOpStatus('db', 'r', 't', 'bad')).rejects.toMatchObject({ code: 'protocol_error' });
    await expect(client.getDdlOpStatus('db', 'r', 't', 'bad')).rejects.toMatchObject({ code: 'protocol_error' });
  });

  it('allows subscribe delivery options in token batches', async () => {
    const requests: unknown[] = [];
    const operations = createTokenOperations(
      { auth: 'token', channel: 'http', token, url: 'https://example.test' },
      {
        async request(request) {
          requests.push(request);
          // The production numeric-dial reply path: decode AND project the
          // numeric batch reply with the request's grant expectations (a raw
          // unprojected decodeDbResponse would materialize the empty
          // `interner_delta` map the token validator intentionally rejects).
          return decodeDbReply(numericSubscribeReply(), deriveGrantExpectations((request as { batch?: object }).batch ?? {}));
        },
        async close() {},
      },
      true,
    );
    const operation = subscribe({ store: 'main', table: 'items', deliver: 'records' }, { initial: true, fromVersion: 7 });
    await operations.execute('db', Batch.create().add('live', operation).build());
    expect(requests).toHaveLength(1);
    expect(requests[0]).toMatchObject({
      op: 'execute',
      db: 'db',
      query_version: 4,
      // The stub captures the named builder request BEFORE transport lowering,
      // so the entry is the flat SubscribeOp (no adapter `op` wrapper yet).
      batch: { queries: { live: { subscribe: [{ table: 'items' }], deliver: 'records', initial: true, from_version: 7 } } },
    });
  });
  it('retains builder updates and posts the update condition', async () => {
    const { client, requests } = harness();
    const update = Batch.create().add('change', { update: 'items', set: { count: 2 }, where: { op: 'eq', field: ['id'], value: 1 } }).build();
    await client.execute('db', update);
    const wire = requests[0]?.body as { batch: { queries: Record<string, Record<string, unknown>> } };
    const query = wire.batch.queries['0'];
    expect(query).toMatchObject({ op: { variant: 'update', where: { variant: 'eq', field: ['id'], value: { variant: 'Int', value: 1 } } } });
    expect((query?.op as Record<string, unknown>).where).toBeDefined();
  });
  it('rejects malformed batch and visibility protocol responses', async () => {
    const { client } = harness([bytesOf(1), numericVisibilityUnknownState()]);
    await expect(client.execute('db', request())).rejects.toMatchObject({ code: 'protocol_error' });
    await expect(client.waitForVisibility('db', 'r', 4n, { mode: 'bounded', timeout_ms: 1 })).rejects.toMatchObject({ code: 'protocol_error' });
  });

});
