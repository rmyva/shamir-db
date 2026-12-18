import { createServer, type IncomingMessage, type ServerResponse } from 'node:http';
import type { AddressInfo } from 'node:net';
import * as https from 'node:https';
import { describe, expect, it, vi } from 'vitest';
import { ApiToken } from '../../../entry/api-token.js';
import { createNodeTokenPlatform } from '../http-node.js';
import { TokenHttpTransport } from '../../../core/protocol/token/http.js';
import { encodeDbResponse } from '../../../core/support/wire-dict/root/response.js';
import { decodeDbRequest } from '../../../core/support/wire-dict/root/request.js';
import { StrictReader, type WireMap, type WireValue } from '../../../core/support/wire-dict/primitives/reader.js';
import { DB_REQUEST_IDS, DB_REQUEST_PAYLOAD_FIELDS } from '../../../core/support/wire-dict/ids/generated/ids.gen.js';
import { Query } from '../../../core/builders/read/query.js';
import { Batch } from '../../../core/builders/write/batch.js';
import type { NodeTokenHttpConnectOptions } from '../../../core/types/connection.js';

function numericBatchBody(): Uint8Array {
  return encodeDbResponse({ kind: 'batch', response: {
    id: 1,
    results: { read: { records: [] } },
    execution_plan: [['read']],
    execution_time_us: 42,
  } });
}

function asWireMap(value: WireValue, what: string): WireMap {
  const entries = value !== null && typeof value === 'object' ? (value as { entries?: unknown }).entries : undefined;
  if (!Array.isArray(entries)) {
    throw new Error(`${what}: expected a wire map`);
  }
  return value as WireMap;
}

/** Parse the raw numeric execute body and return the raw BatchRequest wire
 * map, traversing the generated root tables: `DbRequest.execute` (id
 * `DB_REQUEST_IDS.execute.id`) → its `batch` member (the declaration index
 * in `DB_REQUEST_PAYLOAD_FIELDS.execute`). Bounded generic `WireMap` parse
 * through the strict reader — no hand hex. */
function rawExecuteBatchMap(body: Buffer): WireMap {
  const reader = new StrictReader(new Uint8Array(body));
  const root = asWireMap(reader.readValue(), 'raw execute request');
  reader.finish();
  const executeId = DB_REQUEST_IDS.execute.id;
  const batchIndex = DB_REQUEST_PAYLOAD_FIELDS.execute.find((field) => field.wire === 'batch')?.index;
  if (batchIndex === undefined) {
    throw new Error('the Execute payload table has no "batch" member');
  }
  const payload = asWireMap((root.entries.find((entry) => entry.key === executeId)?.value) ?? null, 'raw execute request');
  return asWireMap((payload.entries.find((entry) => entry.key === batchIndex)?.value) ?? null, 'raw execute request');
}

const rawToken = 'shk1.AAAAAAAAAAAAAAAAAAAAAA.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA';
const token = ApiToken.from(rawToken);
type Reply = { status?: number; headers?: Record<string, string>; body?: Uint8Array; hang?: boolean; abort?: boolean };
type Seen = { url: string; method?: string; authorization?: string; contentType?: string; body: Buffer };
function startServer(handler: (request: IncomingMessage, response: ServerResponse, seen: Seen) => void) {
  const seen: Seen[] = [];
  const server = createServer((request, response) => {
    const chunks: Buffer[] = [];
    request.on('data', chunk => chunks.push(Buffer.from(chunk)));
    request.on('end', () => {
      const item: Seen = { url: request.url ?? '', method: request.method, authorization: request.headers.authorization, contentType: request.headers['content-type'], body: Buffer.concat(chunks) };
      seen.push(item);
      handler(request, response, item);
    });
  });
  const ready = new Promise<number>((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => resolve((server.address() as AddressInfo).port));
  });
  return { server, seen, ready };
}
const options = (port: number, extra: Partial<NodeTokenHttpConnectOptions> = {}): NodeTokenHttpConnectOptions => ({ auth: 'token', channel: 'http', url: `http://127.0.0.1:${port}`, token, ...extra });
function msgpackReply(value: unknown, status = 200, headers: Record<string, string> = {}): Reply {
  return { status, headers: { 'content-type': 'application/msgpack', ...headers }, body: encodeDbResponse(value as { kind: string }) };
}
function answer(reply: Reply) {
  return (_request: IncomingMessage, response: ServerResponse) => {
    response.writeHead(reply.status ?? 200, reply.headers);
    if (reply.hang) return;
    if (reply.abort) { response.write(Buffer.from([0x81])); response.socket?.destroy(); return; }
    response.end(reply.body ?? encodeDbResponse({ kind: 'pong' }));
  };
}
async function shutdown(server: ReturnType<typeof createServer>, clients: Array<{ close(): Promise<void> }>): Promise<void> {
  await Promise.allSettled(clients.map(client => client.close()));
  server.closeAllConnections();
  await new Promise<void>(resolve => server.close(() => resolve()));
}
function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(done => { resolve = done; });
  return { promise, resolve };
}

describe('Node token HTTP adapter', () => {
  it('validates options and honors zero/default timeout options', async () => {
    const fixture = startServer(answer(msgpackReply({ kind: 'pong' })));
    const port = await fixture.ready;
    const platform = createNodeTokenPlatform(options(port, { requestTimeoutMs: 0, connectTimeoutMs: 0 }));
    try {
      const transport = new TokenHttpTransport(new URL(`http://127.0.0.1:${port}/`), token, platform);
      await expect(transport.request({ op: 'ping' })).resolves.toEqual({ kind: 'pong' });
      await expect(Promise.resolve().then(() => createNodeTokenPlatform(options(port, { url: `http://user:pass@127.0.0.1:${port}` })))).rejects.toThrow();
    } finally { await shutdown(fixture.server, [platform]); }
  });

  it('uses auth header only and performs ping plus builder-backed msgpack execute without interner fields', async () => {
    const resultBody = numericBatchBody();
    const fixture = startServer((_request, response, seen) => {
      if (seen.method === 'GET') { response.writeHead(200, { 'content-type': 'application/msgpack' }); response.end(encodeDbResponse({ kind: 'pong' })); return; }
      response.writeHead(200, { 'content-type': 'application/msgpack' });
      response.end(resultBody);
    });
    const port = await fixture.ready;
    const platform = createNodeTokenPlatform(options(port));
    const transport = new TokenHttpTransport(new URL(`http://127.0.0.1:${port}/`), token, platform);
    try {
      await expect(transport.request({ op: 'ping' })).resolves.toEqual({ kind: 'pong' });
      const batch = Batch.create('b').add('read', Query.from('items').select(['name'])).build();
      const executeResult = await transport.request({ op: 'execute', db: 'app', batch, query_version: 4 });
      expect(executeResult).toEqual({ kind: 'batch', response: { id: 1, results: { read: { records: [] } }, execution_plan: [['read']], execution_time_us: 42 } });
      expect(fixture.seen).toHaveLength(2);
      for (const item of fixture.seen) {
        expect(item.authorization).toBe(`Bearer ${rawToken}`);
        expect(item.url).not.toContain(rawToken);
        expect(item.body.toString()).not.toContain(rawToken);
      }
      expect(fixture.seen[0]).toMatchObject({ method: 'GET', url: '/shamir/v1/ping', body: Buffer.alloc(0) });
      expect(fixture.seen[1]).toMatchObject({ method: 'POST', url: '/shamir/v1/request', contentType: 'application/msgpack' });
      const wire = decodeDbRequest(fixture.seen[1].body) as Record<string, unknown>;
      expect(wire).toMatchObject({ op: 'execute', db: 'app' });
      expect(wire).not.toHaveProperty('interner_epochs');
      expect(wire).not.toHaveProperty('result_encoding');
      const wireBatch = wire.batch as { queries: Record<string, Record<string, unknown>> };
      expect(Object.keys(wireBatch.queries)).toContain('read');
      // Rust `BatchRequest.interner_epochs` (batch_request.rs declaration
      // index 11) is a RETIRED tombstone: never emitted, refused on decode.
      const rawBatch = rawExecuteBatchMap(fixture.seen[1].body);
      expect(rawBatch.entries.some((entry) => entry.key === 11)).toBe(false);
      expect(wireBatch).not.toHaveProperty('interner_epochs');
      expect(wireBatch).not.toHaveProperty('records_idmsgpack');
      expect(wireBatch).not.toHaveProperty('result_encoding');
      for (const operation of Object.values(wireBatch.queries)) {
        expect(operation).not.toHaveProperty('records_idmsgpack');
        expect(operation).not.toHaveProperty('interner_epochs');
        expect(operation).not.toHaveProperty('result_encoding');
      }
      // The captured request is the LOWERED numeric wire form, not the
      // pre-lowering builder shape (`batch.queries.read`): compare against
      // the exact adapter output shape pinned in
      // entry/ws/__tests__/token-execute-wire.test.ts.
      expect(wireBatch.queries.read).toEqual({
        op: {
          variant: 'from',
          from: { repo: 'main', table: 'items' },
          select: { items: [{ variant: 'field', path: ['name'], alias: null }], distinct: false },
          where: null, group_by: null, order_by: null, pagination: 'None',
          count_total: false, temporal: 'latest', with_version: false, explain: false,
        },
        return_result: true, after: [], when: null, abort_on_skip: false,
      });
      expect(wireBatch.queries.read).toMatchObject({ op: { from: { repo: 'main', table: 'items' } } });
    } finally { await shutdown(fixture.server, [transport]); }
  });

  it.each([[400,'http_bad_request'],[401,'unauthorized'],[403,'protocol_error'],[404,'http_not_found'],[405,'http_method_not_allowed'],[408,'http_timeout'],[413,'http_body_too_large'],[415,'http_unsupported_media_type'],[431,'http_bad_headers'],[429,'rate_limited'],[503,'server_unavailable']] as const)('maps status %i to %s', async (status, code) => {
    const fixture = startServer(answer({ status, headers: { 'retry-after': '2' }, body: Buffer.from('peer secret') }));
    const port = await fixture.ready;
    const platform = createNodeTokenPlatform(options(port));
    const transport = new TokenHttpTransport(new URL(`http://127.0.0.1:${port}/`), token, platform);
    const result = transport.request({ op: 'ping' });
    try {
      await expect(result).rejects.toMatchObject({ code, ...(status === 429 || status === 503 ? { retryAfterMs: 2000, retryable: true } : {}) });
    } finally { await shutdown(fixture.server, [transport]); }
  });

  it('does not follow redirects', async () => {
    let secondHits = 0;
    const second = createServer((_request, response) => { secondHits++; response.end(encodeDbResponse({ kind: 'pong' })); });
    await new Promise<void>(resolve => second.listen(0, '127.0.0.1', resolve));
    const target = (second.address() as AddressInfo).port;
    const fixture = startServer((_request, response) => { response.writeHead(302, { location: `http://127.0.0.1:${target}/` }); response.end(); });
    const port = await fixture.ready;
    const platform = createNodeTokenPlatform(options(port));
    const transport = new TokenHttpTransport(new URL(`http://127.0.0.1:${port}/`), token, platform);
    const result = transport.request({ op: 'ping' });
    try { await expect(result).rejects.toMatchObject({ code: 'protocol_error' }); expect(fixture.seen).toHaveLength(1); expect(secondHits).toBe(0); }
    finally { await shutdown(fixture.server, [transport]); second.closeAllConnections(); await new Promise<void>(resolve => second.close(() => resolve())); }
  });

  it('caps streamed response at 16 MiB and maps an aborted response', async () => {
    const large = startServer((_request, response) => { response.writeHead(200, { 'content-type': 'application/msgpack' }); response.end(Buffer.alloc(16 * 1024 * 1024 + 1)); });
    const port = await large.ready;
    const platform = createNodeTokenPlatform(options(port));
    const transport = new TokenHttpTransport(new URL(`http://127.0.0.1:${port}/`), token, platform);
    const result = transport.request({ op: 'ping' });
    try { await expect(result).rejects.toMatchObject({ code: 'http_body_too_large' }); }
    finally { await shutdown(large.server, [transport]); }

    const broken = startServer(answer({ abort: true }));
    const brokenPort = await broken.ready;
    const brokenPlatform = createNodeTokenPlatform(options(brokenPort));
    const brokenTransport = new TokenHttpTransport(new URL(`http://127.0.0.1:${brokenPort}/`), token, brokenPlatform);
    const aborted = brokenTransport.request({ op: 'ping' });
    try { await expect(aborted).rejects.toMatchObject({ code: 'network_error' }); }
    finally { await shutdown(broken.server, [brokenTransport]); }
  });

  it('aborts on request deadline after the socket has connected', async () => {
    const accepted = deferred<void>();
    const fixture = startServer((_request, _response) => { accepted.resolve(); });
    const port = await fixture.ready;
    const platform = createNodeTokenPlatform(options(port, { requestTimeoutMs: 0 }));
    const transport = new TokenHttpTransport(new URL(`http://127.0.0.1:${port}/`), token, platform, { requestTimeoutMs: 40 });
    const result = transport.request({ op: 'ping' });
    try { await expect(result).rejects.toMatchObject({ code: 'client_timeout' }); }
    finally { await shutdown(fixture.server, [transport]); }
  });

  it('honors platform lifetime abort signal on direct requests', async () => {
    const accepted = deferred<void>();
    const fixture = startServer((_request, _response) => { accepted.resolve(); });
    const port = await fixture.ready;
    const lifetime = new AbortController();
    const platform = createNodeTokenPlatform(options(port, { signal: lifetime.signal }));
    const requestSignal = new AbortController();
    expect(requestSignal.signal).not.toBe(lifetime.signal);
    const pending = platform.requestHttp(new URL(`http://127.0.0.1:${port}/shamir/v1/ping`), token, { method: 'GET', headers: {}, signal: requestSignal.signal, redirect: 'error', credentials: 'omit' });
    try {
      const rejection = expect(pending).rejects.toMatchObject({ code: 'client_aborted' });
      await accepted.promise;
      lifetime.abort();
      await rejection;
      await expect(platform.requestHttp(new URL(`http://127.0.0.1:${port}/shamir/v1/ping`), token, { method: 'GET', headers: {}, signal: new AbortController().signal, redirect: 'error', credentials: 'omit' })).rejects.toMatchObject({ code: 'client_aborted' });
    } finally { await shutdown(fixture.server, [platform]); }
  });

  it('honors request and lifetime abort signals and closes active/idle owned agents only', async () => {
    const accepted = deferred<void>();
    let requests = 0;
    const fixture = startServer((_request, response) => {
      requests++;
      if (requests === 1) { response.writeHead(200, { 'content-type': 'application/msgpack' }); response.end(encodeDbResponse({ kind: 'pong' })); }
      else accepted.resolve();
    });
    const port = await fixture.ready;
    const platform = createNodeTokenPlatform(options(port));
    const transport = new TokenHttpTransport(new URL(`http://127.0.0.1:${port}/`), token, platform);
    try {
      await expect(transport.request({ op: 'ping' })).resolves.toEqual({ kind: 'pong' });
      const controller = new AbortController();
      const pending = transport.request({ op: 'ping' }, { signal: controller.signal });
      await accepted.promise;
      const rejection = expect(pending).rejects.toMatchObject({ code: 'client_aborted' });
      controller.abort();
      await rejection;
      const agentDestroy = vi.spyOn(https.Agent.prototype, 'destroy');
      const globalAgentDestroy = vi.spyOn(https.globalAgent, 'destroy');
      try {
        const lifetimePending = transport.request({ op: 'ping' });
        await accepted.promise;
        const lifetimeRejection = expect(lifetimePending).rejects.toMatchObject({ code: 'connection_closed' });
        await transport.close();
        await lifetimeRejection;
        expect(agentDestroy).toHaveBeenCalledTimes(1);
        expect(globalAgentDestroy).not.toHaveBeenCalled();
        await expect(transport.request({ op: 'ping' })).rejects.toMatchObject({ code: 'connection_closed' });
      } finally {
        agentDestroy.mockRestore();
        globalAgentDestroy.mockRestore();
      }
    } finally { await shutdown(fixture.server, [transport]); }
  });

});
