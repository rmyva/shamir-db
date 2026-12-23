/**
 * Which calls get a deadline when the caller gives none: every request but a
 * long operation, and the login.
 */

import { describe, it, expect, afterEach, vi } from 'vitest';
import type { FakeClientOptions, FakeClientSession } from '../../../../__tests__/connection/session-wire/session-peer.js';
import { ShamirTimeoutError } from '../../../support/errors.js';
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

  it('set, ends an index build too', async () => {
    const s = await session({ requestTimeoutMs: 30 });
    await expect(s.client.execute('app', indexBatch())).rejects.toBeInstanceOf(ShamirTimeoutError);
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
