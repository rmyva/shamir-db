/**
 * A call without a reply: timeout, abort, closed socket and envelope error are
 * typed, and a lost write is an unknown outcome that is never retryable.
 */

import { describe, it, expect, afterEach } from 'vitest';
import { waitFor, type FakeClientSession } from '../../../../__tests__/connection/session-wire/session-peer.js';
import { numericErrorEnvelope } from '../../../support/wire-dict/__tests__/numeric-envelope.js';
import {
  ConnectionLostError,
  LoginRefusedError,
  ShamirAbortError,
  ShamirServerError,
  ShamirTimeoutError,
  RestHttpError,
  RestUnknownOutcomeError,
  isOutcomeUnknown,
} from '../../../support/errors.js';
import { createNumericExecutor } from '../../../support/dictionary/numeric/executor.js';
import { createDb } from '../../../builders/ddl/index.js';
import { write } from '../../../builders/write/write.js';
import { Query } from '../../../builders/read/query.js';
import { Batch } from '../../../builders/write/batch.js';
import { openSession, reply, request, soleOp } from './harness.js';

const open: FakeClientSession[] = [];
afterEach(async () => {
  while (open.length > 0) await open.pop()!.client.close().catch(() => undefined);
});
async function session(requestTimeoutMs = 0): Promise<FakeClientSession> {
  const s = await openSession({ requestTimeoutMs });
  open.push(s);
  return s;
}

const insertBatch = () => Batch.create().add('i', write.insert('items', [{ name: 'bolt' }])).build();
const readBatch = () => Batch.create().add('r', Query.from('items')).build();
const failureOf = (p: Promise<unknown>): Promise<any> => p.then(() => undefined, (e: unknown) => e);

describe('timeout', () => {
  it('a write without a reply is an unknown outcome, not retryable', async () => {
    const s = await session(30);
    const error = await failureOf(s.client.execute('app', insertBatch()));
    expect(error).toBeInstanceOf(ShamirTimeoutError);
    expect(error.retryable).toBe(false);
    expect(error.unknownOutcome).toBe(true);
    expect(isOutcomeUnknown(error)).toBe(true);
  });

  it('a read without a reply stays retryable', async () => {
    const s = await session(30);
    const error = await failureOf(s.client.execute('app', readBatch()));
    expect(error.retryable).toBe(true);
    expect(isOutcomeUnknown(error)).toBe(false);
  });

  it('so do the reads of the server itself, that of the audit log too', async () => {
    const s = await session(30);
    const calls = [s.client.readLog('app'), s.client.readAudit('app'), s.client.serverMetrics('app')];
    for (const failure of calls.map(failureOf)) {
      const error = await failure;
      expect(error).toBeInstanceOf(ShamirTimeoutError);
      expect(error.retryable).toBe(true);
      expect(isOutcomeUnknown(error)).toBe(false);
    }
  });
});

describe('a transport of the numeric executor', () => {
  const lost = () => Object.assign(new Error('peer eof'), { unknownOutcome: true });
  const executor = createNumericExecutor({ execute: async () => { throw lost(); } });

  it('leaves a read with nothing unknown, a write not', async () => {
    const write = Batch.create().add('d', createDb('shop')).build();
    expect(isOutcomeUnknown(await failureOf(executor.execute('app', readBatch())))).toBe(false);
    expect(isOutcomeUnknown(await failureOf(executor.execute('app', write)))).toBe(true);
  });
});

describe('closed connection', () => {
  it('rejects typed; only the write is an unknown outcome', async () => {
    const s = await session();
    const wrote = failureOf(s.client.execute('app', insertBatch()));
    await request(s);
    const read = failureOf(s.client.execute('app', readBatch()));
    await request(s, 2);
    await s.socket.close();
    const [w, r] = [await wrote, await read];
    expect(w).toBeInstanceOf(ConnectionLostError);
    expect(w.unknownOutcome).toBe(true);
    expect(w.retryable).toBe(false);
    expect(r).toBeInstanceOf(ConnectionLostError);
    expect(r.unknownOutcome).toBe(false);
  });
});

describe('after a lost connection', () => {
  const laterCalls = async (s: FakeClientSession) => {
    const frames = s.requestFrames().length;
    for (let i = 0; i < 3; i++) {
      const error = await failureOf(s.client.execute('app', insertBatch()));
      expect(error).toBeInstanceOf(ConnectionLostError);
      expect(error.unknownOutcome).toBe(false);
    }
    expect(s.requestFrames()).toHaveLength(frames);
  };

  it('every later call names it, and nothing of it is sent', async () => {
    const s = await session();
    const first = failureOf(s.client.execute('app', insertBatch()));
    await request(s);
    await s.socket.close();
    await first;
    await laterCalls(s);
  });

  it('the same when a send is what finds the connection gone', async () => {
    const s = await session();
    // The socket refuses writes before it reports its close.
    s.socket.closed = true;
    await laterCalls(s);
  });
});

/** Open the REST session of `s` over `fetch`. */
async function restOf(s: FakeClientSession, fetch: () => Promise<never>) {
  const opening = s.client.openRestSession('localhost:8443', { fetch });
  expect(await request(s)).toMatchObject({ op: 'open_rest_session' });
  reply(s, {
    kind: 'rest_session_opened',
    handle: new Uint8Array(32).fill(2),
    generation: 0,
    generation_nonce: new Uint8Array(32).fill(3),
    certificate_sha256: new Uint8Array(32).fill(4),
    expires_at_ns: 5,
    query_version_min: 2,
    query_version_max: 7,
  });
  return opening;
}

describe('a REST reply that is lost', () => {
  it('leaves a write unknown and a read not', async () => {
    const s = await session();
    const rest = await restOf(s, async () => { throw new Error('connection reset'); });
    const nonces = (n: number) =>
      reply(s, { kind: 'rest_nonces_issued', nonces: new Uint8Array(32).fill(n), ttl_ms: 30_000 }, n);
    const wrote = failureOf(rest.execute('app', insertBatch()));
    await request(s, 2);
    nonces(2);
    const w = await wrote;
    expect(w).toBeInstanceOf(RestUnknownOutcomeError);
    expect(isOutcomeUnknown(w)).toBe(true);
    const read = failureOf(rest.execute('app', readBatch()));
    await request(s, 3);
    nonces(3);
    const r = await read;
    expect(r).toBeInstanceOf(RestUnknownOutcomeError);
    expect(isOutcomeUnknown(r)).toBe(false);
  });

  it('a status names a refusal before dispatch', () => {
    // A proxy can give these after it forwarded the request.
    expect(new RestHttpError(429, 'http_error')).toMatchObject({ retryable: false, unknownOutcome: true });
    expect(new RestHttpError(401, 'unauthorized')).toMatchObject({ retryable: false, unknownOutcome: false });
    expect(new RestHttpError(500, 'internal_error')).toMatchObject({ retryable: false, unknownOutcome: true });
  });
});

describe('a signal of the numeric executor', () => {
  it('rejects at once, and a request not yet sent is never sent', async () => {
    let sent = 0;
    const executor = createNumericExecutor({
      execute: () => { sent += 1; return new Promise<Uint8Array>(() => undefined); },
    });
    const batch = () => Batch.create().add('d', createDb('shop')).build();
    const early = new AbortController();
    early.abort();
    const refused = await failureOf(executor.withSignal(early.signal).execute('app', batch()));
    expect(refused).toBeInstanceOf(ShamirAbortError);
    expect(refused.unknownOutcome).toBe(false);
    expect(sent).toBe(0);
    const late = new AbortController();
    const pending = failureOf(executor.withSignal(late.signal).execute('app', batch()));
    await waitFor(() => sent === 1);
    late.abort();
    const aborted = await pending;
    expect(aborted).toBeInstanceOf(ShamirAbortError);
    expect(aborted.unknownOutcome).toBe(true);
  });
});

describe('REST control requests on the connection', () => {
  it('a write whose REST nonce was lost was never sent', async () => {
    const s = await session();
    const opening = s.client.openRestSession('localhost:8443', {
      fetch: async () => { throw new Error('nothing may be sent'); },
    });
    expect(await request(s)).toMatchObject({ op: 'open_rest_session' });
    reply(s, {
      kind: 'rest_session_opened',
      handle: new Uint8Array(32).fill(2),
      generation: 0,
      generation_nonce: new Uint8Array(32).fill(3),
      certificate_sha256: new Uint8Array(32).fill(4),
      expires_at_ns: 5,
      query_version_min: 2,
      query_version_max: 7,
    });
    const rest = await opening;
    const lost = failureOf(rest.execute('app', insertBatch()));
    expect(await request(s, 2)).toMatchObject({ op: 'issue_rest_nonces' });
    await s.socket.close();
    const error = await lost;
    expect(error).toBeInstanceOf(ConnectionLostError);
    expect(isOutcomeUnknown(error)).toBe(false);
  });
});

describe('session envelope errors', () => {
  for (const [code, retryable, unknown] of [
    ['session_expired', false, false],
    ['rate_limited', true, false],
    ['application_error', false, true],
    ['code_of_a_newer_server', false, true],
  ] as const) {
    it(`${code} is a ShamirServerError`, async () => {
      const s = await session();
      const pending = failureOf(s.client.execute('app', insertBatch()));
      await request(s);
      s.socket.pushFrame(numericErrorEnvelope(s.requestFrames()[0]!.envelope.requestId, code));
      const error = await pending;
      expect(error).toBeInstanceOf(ShamirServerError);
      expect(error.code).toBe(code);
      expect(error.retryable).toBe(retryable);
      expect(error.unknownOutcome).toBe(unknown);
    });
  }

  it('a rid-less error types every pending and later request', async () => {
    const s = await session();
    const pending = failureOf(s.client.ping());
    await request(s);
    s.socket.pushFrame(numericErrorEnvelope(undefined, 'session_invalidated'));
    expect((await pending).code).toBe('session_invalidated');
    expect(await failureOf(s.client.ping())).toBeInstanceOf(ShamirServerError);
  });
});

describe('AbortSignal', () => {
  it('a signal already aborted sends nothing', async () => {
    const s = await session();
    const controller = new AbortController();
    controller.abort('abort reason identity');
    const error = await failureOf(s.client.execute('app', insertBatch(), undefined, { signal: controller.signal }));
    expect(error).toBeInstanceOf(ShamirAbortError);
    expect(error.name).toBe('AbortError');
    expect(error.reason).toBe('abort reason identity');
    expect(error.unknownOutcome).toBe(false);
    // The send chain is asynchronous: give a frame the time to leave.
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(s.requestFrames()).toHaveLength(0);
  });

  it('aborting a sent write rejects at once with an unknown outcome', async () => {
    const s = await session();
    const controller = new AbortController();
    const pending = failureOf(s.client.execute('app', insertBatch(), undefined, { signal: controller.signal }));
    await request(s);
    controller.abort();
    const error = await pending;
    expect(error).toBeInstanceOf(ShamirAbortError);
    expect(error.unknownOutcome).toBe(true);
    expect(error.retryable).toBe(false);
    // The late reply routes to nothing and the session goes on.
    reply(s, { kind: 'pong' });
    const ping = s.client.ping();
    await request(s, 2);
    reply(s, { kind: 'pong' }, 2);
    await expect(ping).resolves.toEqual({ kind: 'pong' });
  });
});

describe('AbortSignal on auth-key calls', () => {
  it('is taken by the call, not passed to the request builder', async () => {
    // Auth keys are refused over the browser profile: use local IPC.
    const s = await openSession({ transport: 'ipc' });
    open.push(s);
    const controller = new AbortController();
    const pending = failureOf(s.client.listAuthKeys({ forUser: 'bob', signal: controller.signal }));
    expect(await request(s)).toMatchObject({ op: 'list_auth_keys', for_user: 'bob' });
    controller.abort();
    const error = await pending;
    expect(error).toBeInstanceOf(ShamirAbortError);
    // A read: repeating it is safe.
    expect(error.unknownOutcome).toBe(false);
  });
});

describe('interactive transaction handles', () => {
  it('a 64-bit handle is echoed without loss', async () => {
    const s = await session();
    const begun = s.client.txBegin('app', 'main');
    await request(s);
    reply(s, { kind: 'tx_opened', tx_handle: 2n ** 62n + 3n, snapshot_version: 1, isolation: 'snapshot' });
    const opened = await begun;
    expect(opened.tx_handle).toBe(2n ** 62n + 3n);
    void s.client.txRollback('app', opened.tx_handle).catch(() => undefined);
    expect((await request(s, 2))['tx_handle']).toBe(2n ** 62n + 3n);
  });
});

describe('cursor', () => {
  const page = (value: string, hasMore: boolean) => ({
    kind: 'cursor_page',
    cursor_id: 5,
    page: { records: [{ rowKind: 'full', value: { entries: [{ key: 1n, value }] } }] },
    has_more: hasMore,
  });

  it('takes a new page size for the next fetch', async () => {
    const s = await session();
    const cursor = s.client.streamCursor('app', Query.from('items'), 1);
    const first = cursor.next();
    expect((await request(s))['page_size']).toBe(1);
    reply(s, page('a', true));
    await first;
    const second = cursor.setPageSize(50).next();
    expect((await request(s, 2))['page_size']).toBe(50);
    reply(s, page('b', false), 2);
    expect((await second).value).toEqual({ name: 'b' });
    expect(() => cursor.setPageSize(0)).toThrow(RangeError);
  });

  it('a queued create_cursor timeout stays known, then the next call opens it', async () => {
    const s = await session(30);
    let releaseDrain!: () => void;
    let drainedCalls = 0;
    Object.assign(s.socket, {
      drained: () => {
        drainedCalls += 1;
        if (drainedCalls === 1) return new Promise<void>((resolve) => { releaseDrain = resolve; });
        return undefined;
      },
    });

    const queued = s.client.ping();
    await request(s);
    reply(s, { kind: 'pong' });
    const cursor = s.client.streamCursor('app', Query.from('items'), 1);
    const first = failureOf(cursor.next());
    await expect(queued).resolves.toMatchObject({ kind: 'pong' });
    const timeout = await first;
    expect(timeout).toBeInstanceOf(ShamirTimeoutError);
    expect(timeout.unknownOutcome).toBe(false);
    expect(timeout.retryable).toBe(true);
    expect(s.requestFrames()).toHaveLength(1);

    releaseDrain();
    const retry = cursor.next();
    expect(await request(s, 2)).toMatchObject({ op: 'create_cursor' });
    reply(s, page('opened', false), 2);
    expect(await retry).toMatchObject({ done: false, value: { name: 'opened' } });
    expect(s.requestFrames()).toHaveLength(2);
  });

  it('aborting before create_cursor is sent stays known and sends nothing', async () => {
    const s = await session();
    const controller = new AbortController();
    controller.abort('before send');
    const cursor = s.client.streamCursor('app', Query.from('items'), 1, { signal: controller.signal });

    const error = await failureOf(cursor.next());
    expect(error).toBeInstanceOf(ShamirAbortError);
    expect(error.unknownOutcome).toBe(false);
    expect(s.requestFrames()).toHaveLength(0);
    expect(await failureOf(cursor.next())).toMatchObject({ unknownOutcome: false });
    expect(s.requestFrames()).toHaveLength(0);
  });

  it('aborting a sent create_cursor leaves an unknown outcome and blocks reopen', async () => {
    const s = await session();
    const controller = new AbortController();
    const cursor = s.client.streamCursor('app', Query.from('items'), 1, { signal: controller.signal });
    const pending = failureOf(cursor.next());
    expect(await request(s)).toMatchObject({ op: 'create_cursor' });

    controller.abort('after send');
    const error = await pending;
    expect(error).toBeInstanceOf(ShamirAbortError);
    expect(error.unknownOutcome).toBe(true);
    expect(error.retryable).toBe(false);
    expect(await failureOf(cursor.next())).toBe(error);
    expect(s.requestFrames()).toHaveLength(1);
    await expect(failureOf(cursor.close())).resolves.toBe(error);
  });

  it('a lost fetch is not repeated, and close still cancels the cursor', async () => {
    const s = await session();
    const controller = new AbortController();
    const cursor = s.client.streamCursor('app', Query.from('items'), 1, { signal: controller.signal });
    const first = cursor.next();
    await request(s);
    reply(s, page('a', true));
    await first;
    const lost = failureOf(cursor.next());
    await request(s, 2);
    controller.abort();
    const error = await lost;
    expect(error).toBeInstanceOf(ShamirAbortError);
    expect(await failureOf(cursor.next())).toBe(error);
    expect(s.requestFrames()).toHaveLength(2);
    void cursor.close();
    expect(await request(s, 3)).toMatchObject({ op: 'cancel_cursor' });
    reply(s, { kind: 'cursor_closed', cursor_id: 5 }, 3);
  });
});

describe('the batch debug name', () => {
  it('stays local: the batch is sent', async () => {
    const s = await session();
    void s.client.execute('app', Batch.create().name('report').add('r', Query.from('items')).build())
      .catch(() => undefined);
    expect(soleOp(await request(s))['variant']).toBe('from');
  });
});

describe('a refused login', () => {
  it('is retryable only before the challenge', () => {
    expect(new LoginRefusedError('before the challenge').retryable).toBe(true);
    expect(new LoginRefusedError('after the proof').retryable).toBe(false);
  });
});
