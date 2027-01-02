/**
 * Which calls get a deadline when the caller gives none: the batch execution
 * limit when present, otherwise every request but a long operation, plus login.
 */

import { describe, it, expect, afterEach, vi } from 'vitest';
import type { FakeClientOptions, FakeClientSession } from '../../../../__tests__/connection/session-wire/session-peer.js';
import { ShamirTimeoutError } from '../../../support/errors.js';
import { decodeDbRequest } from '../../../support/wire-dict/root/request.js';
import { encodeDbResponse } from '../../../support/wire-dict/root/response.js';
import { numericResponseEnvelope } from '../../../support/wire-dict/__tests__/numeric-envelope.js';
import { decodeProofRequestFrame } from '../../../../session-wire/proof.js';
import { createIndex } from '../../../builders/ddl/ddl-index.js';
import { write } from '../../../builders/write/write.js';
import { Batch } from '../../../builders/write/batch.js';
import { isLongRequest, requestDeadline } from '../../api/deadline.js';
import { withHandshakeTimeout } from '../../api/internals.js';
import { openSession } from './harness.js';

const open: FakeClientSession[] = [];
afterEach(async () => {
  vi.useRealTimers();
  while (open.length > 0) {
    const s = open.pop()!;
    await s.socket.close();
    await s.client.close().catch(() => undefined);
  }
});
async function session(opts: FakeClientOptions): Promise<FakeClientSession> {
  const s = await openSession(opts);
  open.push(s);
  return s;
}

const insertBatch = () => Batch.create().add('i', write.insert('items', [{ name: 'bolt' }])).build();
const indexBatch = () => Batch.create().add('x', createIndex('by_name', 'items', [['name']])).build();
const limitedInsertBatch = (seconds: number) => Batch.create()
  .add('i', write.insert('items', [{ name: 'bolt' }]))
  .limits({ max_execution_time_secs: seconds })
  .build();
const limitedIndexBatch = (seconds: number) => Batch.create()
  .add('x', createIndex('by_name', 'items', [['name']]))
  .limits({ max_execution_time_secs: seconds })
  .build();
const execute = (batch: object) => ({ op: 'execute', db: 'app', batch });

/** What became of `call`, without waiting for it. */
function watch(call: Promise<unknown>): { outcome: unknown } {
  const seen: { outcome: unknown } = { outcome: 'pending' };
  void call.then(() => { seen.outcome = 'answered'; }, (error: unknown) => { seen.outcome = error; });
  return seen;
}

describe('which requests are long', () => {
  it('an index build or a migration apply, also nested; not a write', () => {
    expect(isLongRequest(execute(indexBatch()))).toBe(true);
    const apply = { application_schema: true, operation: 'apply_application_schema_migration' };
    const nested = { queries: { n: { batch: { queries: { a: apply } } } } };
    expect(isLongRequest({ op: 'tx_execute', batch: nested })).toBe(true);
    expect(isLongRequest(execute(insertBatch()))).toBe(false);
    expect(isLongRequest({ op: 'ping' })).toBe(false);
  });

  it('follows batch execution limits for regular operations while caller timeouts win', () => {
    expect(requestDeadline(undefined, execute(limitedInsertBatch(90)))).toBe(95_000);
    expect(requestDeadline(undefined, execute(limitedInsertBatch(0)))).toBe(6_000);
    expect(requestDeadline(40_000, execute(limitedInsertBatch(90)))).toBe(40_000);
    expect(requestDeadline(0, execute(limitedInsertBatch(90)))).toBe(0);
  });

  it('leaves long operations unlimited even when the batch has a time limit', () => {
    expect(requestDeadline(undefined, execute(limitedIndexBatch(90)))).toBe(0);
  });

  it('uses the default for invalid batch execution limits', () => {
    for (const seconds of [-1, 1.5, Number.NaN, Number.POSITIVE_INFINITY, Number.MAX_SAFE_INTEGER + 1]) {
      expect(requestDeadline(undefined, execute(limitedInsertBatch(seconds)))).toBe(35_000);
    }
  });

  it('caps large execution limits to the server ceiling plus margin', () => {
    expect(requestDeadline(undefined, execute(limitedInsertBatch(Number.MAX_SAFE_INTEGER))))
      .toBe(3_605_000);
  });

  it('a deadline of the caller always wins', () => {
    expect(requestDeadline(undefined, execute(indexBatch()))).toBe(0);
    expect(requestDeadline(undefined, execute(insertBatch()))).toBe(35_000);
    expect(requestDeadline(50, execute(indexBatch()))).toBe(50);
    expect(requestDeadline(0, execute(insertBatch()))).toBe(0);
  });
});

describe('the deadline of a connection', () => {
  it('unset, spares an index build and still ends a write', async () => {
    const s = await session({ defaultRequestTimeout: true });
    vi.useFakeTimers();
    const built = watch(s.client.execute('app', indexBatch()));
    const wrote = watch(s.client.execute('app', insertBatch()));
    await vi.advanceTimersByTimeAsync(120_000);
    expect(wrote.outcome).toBeInstanceOf(ShamirTimeoutError);
    expect(built.outcome).toBe('pending');
  });

  it('a zero batch limit uses the server minimum plus margin and validates the sent request', async () => {
    const s = await session({ defaultRequestTimeout: true });
    vi.useFakeTimers();
    let sentFrame: ReturnType<FakeClientSession['requestFrames']>[number] | undefined;
    const sent = new Promise<void>((resolve) => {
      s.socket.onSend = (body) => {
        sentFrame = decodeProofRequestFrame(body);
        resolve();
      };
    });
    const pending = watch(s.client.execute('app', limitedInsertBatch(0)));
    await sent;
    expect(sentFrame).toBeDefined();
    const frame = sentFrame;
    if (frame === undefined) throw new Error('deadline request frame was not captured');
    expect(s.holderVerify(frame)).toBe(true);
    const request = decodeDbRequest(frame.envelope.body) as {
      op?: unknown;
      batch?: { limits?: { max_execution_time_secs?: unknown } };
    };
    expect(request.op).toBe('execute');
    const decodedLimit = request.batch?.limits?.max_execution_time_secs;
    expect(typeof decodedLimit).toBe('number');
    expect(decodedLimit).toBe(0);

    await vi.advanceTimersByTimeAsync(5_999);
    expect(pending.outcome).toBe('pending');
    await vi.advanceTimersByTimeAsync(1);
    expect(pending.outcome).toMatchObject({
      name: 'ShamirTimeoutError',
      phase: 'request',
    });
  });

  it('set, ends an index build too', async () => {
    const s = await session({ requestTimeoutMs: 30 });
    await expect(s.client.execute('app', indexBatch())).rejects.toBeInstanceOf(ShamirTimeoutError);
  });
});

describe('keepalive channel outcome and rearm', () => {
  const answerPongs = (s: FakeClientSession): void => {
    s.socket.onSend = (body) => {
      const rid = decodeProofRequestFrame(body).envelope.requestId;
      s.socket.pushFrame(numericResponseEnvelope(rid, encodeDbResponse({ kind: 'pong' })));
    };
  };

  const fakeKeepaliveTimers = (): void => {
    vi.useFakeTimers({
      toFake: ['setTimeout', 'clearTimeout', 'setInterval', 'clearInterval', 'Date', 'performance'],
    });
  };

  it('fails pending calls without losing sent-write outcomes, and rejects future sends', async () => {
    const s = await session({ requestTimeoutMs: 0 });
    s.client.setKeepalive(null);
    fakeKeepaliveTimers();
    try {
      answerPongs(s);
      await s.client.ping(); // Anchor the channel clock under fake timers.
      s.socket.onSend = () => undefined;
      s.client.setKeepalive(10);
      const write = s.client.txCommit('app', 7).then(() => undefined, (error: unknown) => error);
      const read = s.client.ping().then(() => undefined, (error: unknown) => error);
      await vi.advanceTimersByTimeAsync(0);
      expect(s.socket.bodySent).toHaveLength(5); // reconnect, proof, anchor ping, write, read
      const requests = s.requestFrames();
      expect(requests.map((frame) => decodeDbRequest(frame.envelope.body)['op']))
        .toEqual(['ping', 'tx_commit', 'ping']);
      expect(requests.every((frame) => s.holderVerify(frame))).toBe(true);

      await vi.advanceTimersByTimeAsync(10); // Keepalive ping leaves.
      expect(s.socket.bodySent).toHaveLength(6);
      expect(s.requestFrames().every((frame) => s.holderVerify(frame))).toBe(true);
      await vi.advanceTimersByTimeAsync(30_000);
      await expect(write).resolves.toMatchObject({ name: 'ConnectionLostError', unknownOutcome: true });
      await expect(read).resolves.toMatchObject({ name: 'ConnectionLostError', unknownOutcome: false });
      const count = s.socket.bodySent.length;
      await expect(s.client.ping()).rejects.toMatchObject({ name: 'ConnectionLostError', unknownOutcome: false });
      expect(s.socket.bodySent).toHaveLength(count);
    } finally {
      s.client.setKeepalive(null);
      vi.useRealTimers();
    }
  });

  it('rearms keepalive after a successful pong', async () => {
    const s = await session({ requestTimeoutMs: 0 });
    s.client.setKeepalive(null);
    fakeKeepaliveTimers();
    try {
      answerPongs(s);
      await s.client.ping();
      const beforeKeepalive = s.socket.bodySent.length;
      s.client.setKeepalive(10);
      await vi.advanceTimersByTimeAsync(10);
      expect(s.socket.bodySent).toHaveLength(beforeKeepalive + 1);
      await vi.advanceTimersByTimeAsync(9);
      expect(s.socket.bodySent).toHaveLength(beforeKeepalive + 1);
      await vi.advanceTimersByTimeAsync(1);
      expect(s.socket.bodySent).toHaveLength(beforeKeepalive + 2);
    } finally {
      s.client.setKeepalive(null);
      vi.useRealTimers();
    }
  });

  it('does not send a write whose asynchronous proof finishes after keepalive failure', async () => {
    let holdSignature = false;
    let releaseSignature: (() => void) | undefined;
    let markSigningStarted: (() => void) | undefined;
    const signingStarted = new Promise<void>((resolve) => { markSigningStarted = resolve; });
    const holder = {
      kind: 2 as const,
      synchronous: false,
      prove: async (_transcript: Uint8Array): Promise<Uint8Array> => {
        if (holdSignature) {
          markSigningStarted?.();
          await new Promise<void>((resolve) => { releaseSignature = resolve; });
        }
        return new Uint8Array(32);
      },
    };
    const s = await session({ requestTimeoutMs: 0, holder });
    s.client.setKeepalive(null);
    fakeKeepaliveTimers();
    try {
      answerPongs(s);
      await s.client.ping();
      const sentBeforeWrite = s.socket.bodySent.length;
      s.socket.onSend = () => undefined;
      holdSignature = true;
      s.client.setKeepalive(10);
      const write = s.client.txCommit('app', 7).then(() => undefined, (error: unknown) => error);
      await signingStarted;

      await vi.advanceTimersByTimeAsync(10); // Keepalive ping queues behind the held signature.
      await vi.advanceTimersByTimeAsync(30_000); // Its reply deadline fails the channel.
      await expect(write).resolves.toMatchObject({ name: 'ConnectionLostError', unknownOutcome: false });
      expect(s.socket.bodySent).toHaveLength(sentBeforeWrite);

      releaseSignature?.();
      await vi.advanceTimersByTimeAsync(0);
      expect(s.socket.bodySent).toHaveLength(sentBeforeWrite);
    } finally {
      releaseSignature?.();
      s.client.setKeepalive(null);
      vi.useRealTimers();
    }
  });
});

describe('the deadline of a login', () => {
  const never = () => new Promise<never>(() => {});

  it('is 30 seconds when unset', async () => {
    vi.useFakeTimers();
    const login = watch(withHandshakeTimeout(undefined, never));
    await vi.advanceTimersByTimeAsync(29_999);
    expect(login.outcome).toBe('pending');
    await vi.advanceTimersByTimeAsync(1);
    expect(login.outcome).toMatchObject({ phase: 'handshake' });
  });

  it('is none when 0', async () => {
    vi.useFakeTimers();
    const login = watch(withHandshakeTimeout(0, never));
    await vi.advanceTimersByTimeAsync(3_600_000);
    expect(login.outcome).toBe('pending');
  });
});
