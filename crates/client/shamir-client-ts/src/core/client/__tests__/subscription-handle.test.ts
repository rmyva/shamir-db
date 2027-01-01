import { createRequire } from 'node:module';
import { describe, it, expect, vi } from 'vitest';
import { SubscriptionRouter } from '../subscription-router.js';
import { SubscriptionHandle } from '../subscription-handle.js';
import type { SubId } from '../../types/stream/subscribe.js';

const hex = (s: string): Uint8Array =>
  Uint8Array.from((s.match(/.{2}/g) as string[]).map((h) => parseInt(h, 16)));

// data_tests.rs RECORDS_HEX — the 21-byte Records literal (with source_ordinal).
const RECORDS_HEX = '81008600a57573657273010002a16b032a04070500';

describe('SubscriptionHandle', () => {
  it('yields events via async iteration', async () => {
    const router = new SubscriptionRouter();
    const handle = new SubscriptionHandle(1, router);

    router.route({ push: 'event', sub: 1, seq: 1, data: new Uint8Array([1]) });
    router.route({ push: 'event', sub: 1, seq: 2, data: new Uint8Array([2]) });

    const ev1 = await handle.next();
    expect(ev1.done).toBe(false);
    expect(ev1.value.kind).toBe('event');
    expect(ev1.value.seq).toBe(1);

    const ev2 = await handle.next();
    expect(ev2.done).toBe(false);
    expect(ev2.value.seq).toBe(2);
  });

  it('resolves waiting next() when event arrives later', async () => {
    const router = new SubscriptionRouter();
    const handle = new SubscriptionHandle(2, router);

    const promise = handle.next();
    router.route({ push: 'event', sub: 2, seq: 1 });

    const result = await promise;
    expect(result.done).toBe(false);
    expect(result.value.seq).toBe(1);
  });

  it('rejects on server Closed after draining prior events', async () => {
    const router = new SubscriptionRouter();
    const handle = new SubscriptionHandle(3, router);

    router.route({ push: 'event', sub: 3, seq: 1 });
    router.route({ push: 'closed', sub: 3, seq: 2 });

    const ev1 = await handle.next();
    expect(ev1.done).toBe(false);
    await expect(handle.next()).rejects.toMatchObject({
      name: 'SubscriptionEndedError',
      reason: { kind: 'closed', seq: 2 },
    });
    await expect(handle.next()).resolves.toMatchObject({ done: true });
  });

  it('for-await-of reports server close after yielding queued events', async () => {
    const router = new SubscriptionRouter();
    const handle = new SubscriptionHandle(4, router);

    router.route({ push: 'event', sub: 4, seq: 1 });
    router.route({ push: 'event', sub: 4, seq: 2 });
    router.route({ push: 'closed', sub: 4, seq: 3 });

    const collected: number[] = [];
    await expect(async () => {
      for await (const ev of handle) collected.push(ev.seq as number);
    }).rejects.toMatchObject({
      name: 'SubscriptionEndedError',
      reason: { kind: 'closed', seq: 3 },
    });
    expect(collected).toEqual([1, 2]);
  });

  it('on() callback style', async () => {
    const router = new SubscriptionRouter();
    const handle = new SubscriptionHandle(5, router);

    const events: number[] = [];
    handle.on((ev) => events.push(ev.seq as number));

    router.route({ push: 'event', sub: 5, seq: 10 });
    router.route({ push: 'event', sub: 5, seq: 20 });
    router.route({ push: 'closed', sub: 5, seq: 30 });

    await vi.waitFor(() => expect(events).toEqual([10, 20]), { timeout: 30_000 });
    // Callback iteration cannot surface a rejection to the caller.
    await expect(handle.next()).resolves.toMatchObject({ done: true });
  });

  it('return() closes immediately', async () => {
    const router = new SubscriptionRouter();
    const handle = new SubscriptionHandle(6, router);

    await handle.return();
    const result = await handle.next();
    expect(result.done).toBe(true);
  });
});

describe('SubscriptionHandle — bounds and terminal semantics (report 451 §3)', () => {
  it('overflow is typed and does not erase the retained queue', async () => {
    const router = new SubscriptionRouter();
    const handle = new SubscriptionHandle(301, router, undefined, undefined, undefined, 2);
    router.route({ push: 'event', sub: 301, seq: 0 });
    router.route({ push: 'event', sub: 301, seq: 1 });
    router.route({ push: 'event', sub: 301, seq: 2, data: hex(RECORDS_HEX) });
    expect(handle.dropped).toBe(1);
    await expect(handle.next()).resolves.toMatchObject({ done: false, value: { seq: 0 } });
    await expect(handle.next()).resolves.toMatchObject({ done: false, value: { seq: 1 } });
    await expect(handle.next()).rejects.toMatchObject({
      name: 'SubscriptionOverflowError',
      maxQueuedEvents: 2,
    });
    await expect(handle.next()).resolves.toMatchObject({ done: true });
    expect(() => new SubscriptionHandle(302, router, undefined, undefined, undefined, 0)).toThrow(RangeError);
  });

  it('establishes overflow before a throwing observer and ignores later events', async () => {
    const router = new SubscriptionRouter();
    const handle = new SubscriptionHandle(306, router, undefined, undefined, undefined, 2);
    const observer = vi.fn(() => {
      throw new Error('observer failed');
    });
    handle.onOverflow = observer;

    router.route({ push: 'event', sub: 306, seq: 0 });
    router.route({ push: 'event', sub: 306, seq: 1 });
    expect(() => router.route({ push: 'event', sub: 306, seq: 2 })).not.toThrow();
    expect(() => router.route({ push: 'event', sub: 306, seq: 3 })).not.toThrow();

    expect(observer).toHaveBeenCalledOnce();
    expect(observer).toHaveBeenCalledWith(1);
    expect(handle.dropped).toBe(1);
    expect(router.has(306)).toBe(false);
    await expect(handle.next()).resolves.toMatchObject({ done: false, value: { seq: 0 } });
    await expect(handle.next()).resolves.toMatchObject({ done: false, value: { seq: 1 } });
    await expect(handle.next()).rejects.toMatchObject({
      name: 'SubscriptionOverflowError',
      maxQueuedEvents: 2,
    });
    await expect(handle.next()).resolves.toMatchObject({ done: true });
  });

  it('reactive-error remains an event and does not end the stream before Closed', async () => {
    const router = new SubscriptionRouter();
    const handle = new SubscriptionHandle(303, router);
    router.route({ push: 'event', sub: 303, seq: 0 });
    router.route({ push: 'event', sub: 303, seq: 1, data: hex('8103810082000a0205') });
    router.route({ push: 'event', sub: 303, seq: 2, data: hex(RECORDS_HEX) });
    router.route({ push: 'closed', sub: 303, seq: 3 });
    await expect(handle.next()).resolves.toMatchObject({ done: false, value: { seq: 0 } });
    const reactive = await handle.next();
    expect(reactive).toMatchObject({ done: false, value: { seq: 1 } });
    expect(handle.decodeData(reactive.value)).toMatchObject({ variant: 'reactive-error', error: { code: 10 } });
    const afterReactive = await handle.next();
    expect(afterReactive).toMatchObject({ done: false, value: { seq: 2 } });
    expect(handle.decodeData(afterReactive.value)).toMatchObject({ variant: 'records', table: 'users' });
    await expect(handle.next()).rejects.toMatchObject({
      name: 'SubscriptionEndedError',
      reason: { kind: 'closed', seq: 3 },
    });
    await expect(handle.next()).resolves.toMatchObject({ done: true });
    expect(router.has(303)).toBe(false);

    const slowRouter = new SubscriptionRouter();
    const slow = new SubscriptionHandle(305, slowRouter, undefined, undefined, undefined, 1);
    slowRouter.route({ push: 'event', sub: 305, seq: 0 });
    slowRouter.route({ push: 'slow_consumer', sub: 305, seq: 1 });
    await expect(slow.next()).resolves.toMatchObject({ done: false, value: { seq: 0 } });
    await expect(slow.next()).rejects.toMatchObject({
      name: 'SubscriptionEndedError',
      reason: { kind: 'slow_consumer', seq: 1 },
    });
    await expect(slow.next()).resolves.toMatchObject({ done: true });

    const local = new SubscriptionHandle(304, new SubscriptionRouter());
    await expect(local.return()).resolves.toMatchObject({ done: true });
    await expect(local.next()).resolves.toMatchObject({ done: true });
  });

  it('plain server close rejects after queued events drain', async () => {
    const router = new SubscriptionRouter();
    const handle = new SubscriptionHandle(1, router);
    router.route({ push: 'gap', sub: 1, seq: 100, gap_at: 50 });
    router.route({ push: 'closed', sub: 1, seq: 100 });
    const ev = await handle.next();
    expect(ev).toMatchObject({ done: false, value: { kind: 'gap', gap_at: 50 } });
    await expect(handle.next()).rejects.toMatchObject({
      name: 'SubscriptionEndedError',
      reason: { kind: 'closed', seq: 100 },
    });
  });

  it('resolves waiting consumers from the queued items before reporting closed', async () => {
    const router = new SubscriptionRouter();
    const handle = new SubscriptionHandle(2, router);
    router.route({ push: 'event', sub: 2, seq: 1 }); // queued (no waiter yet)
    const pending = handle.next(); // waiter registered
    router.route({ push: 'closed', sub: 2, seq: 2 }); // terminal while waiting
    const first = await pending;
    expect(first.done).toBe(false);
    expect(first.value.seq).toBe(1);
    await expect(handle.next()).rejects.toMatchObject({
      name: 'SubscriptionEndedError',
      reason: { kind: 'closed', seq: 2 },
    });
  });

  it('local return and throw discard queued events, including a pending server reason', async () => {
    for (const stop of ['return', 'throw'] as const) {
      const router = new SubscriptionRouter();
      const handle = new SubscriptionHandle(92, router);
      router.route({ push: 'event', sub: 92, seq: 0 });
      router.route({ push: 'closed', sub: 92, seq: 1 });
      await expect(handle[stop]()).resolves.toMatchObject({ done: true });
      await expect(handle.next()).resolves.toEqual({ value: undefined, done: true });
    }
  });

  it('server closed alone drains queued events before rejecting', async () => {
    const router = new SubscriptionRouter();
    const handle = new SubscriptionHandle(93, router);
    router.route({ push: 'event', sub: 93, seq: 0 });
    router.route({ push: 'event', sub: 93, seq: 1 });
    router.route({ push: 'event', sub: 93, seq: 2 });
    router.route({ push: 'closed', sub: 93, seq: 3 });
    for (let seq = 0; seq < 3; seq += 1) {
      await expect(handle.next()).resolves.toMatchObject({ done: false, value: { seq } });
    }
    await expect(handle.next()).rejects.toMatchObject({
      name: 'SubscriptionEndedError',
      reason: { kind: 'closed', seq: 3 },
    });
  });

  it('callback stop discards pushes after the first and stays quiet', async () => {
    const router = new SubscriptionRouter();
    const handle = new SubscriptionHandle(99, router);
    for (let seq = 0; seq < 3; seq += 1) router.route({ push: 'event', sub: 99, seq });
    let entered!: () => void;
    const reached = new Promise<void>(resolve => { entered = resolve; });
    const seen: number[] = [];
    let stop!: () => void;
    stop = handle.on(ev => {
      seen.push(ev.seq as number);
      entered();
      stop();
    });
    await reached;
    await Promise.resolve();
    expect(seen).toEqual([0]);
    expect(await handle.next()).toMatchObject({ done: true });
  });

  it('server callback drains three queued pushes', async () => {
    const router = new SubscriptionRouter();
    const handle = new SubscriptionHandle(97, router);
    const seen: number[] = [];
    let drained!: () => void;
    const drainedThree = new Promise<void>(resolve => { drained = resolve; });
    handle.on(ev => {
      seen.push(ev.seq as number);
      if (seen.length === 3) drained();
    });
    for (let seq = 0; seq < 3; seq += 1) router.route({ push: 'event', sub: 97, seq });
    router.route({ push: 'closed', sub: 97, seq: 3 });
    await drainedThree;
    expect(seen).toEqual([0, 1, 2]);
    // A callback consumer intentionally swallows stream terminal errors.
    await expect(handle.next()).resolves.toMatchObject({ done: true });
  });

  it('uses the default 256-event cap', async () => {
    const router = new SubscriptionRouter();
    const handle = new SubscriptionHandle(4, router);
    for (let seq = 0; seq <= 256; seq += 1) router.route({ push: 'event', sub: 4, seq });
    expect(handle.maxQueuedEvents).toBe(256);
    expect(handle.dropped).toBe(1);
    for (let seq = 0; seq < 256; seq += 1) {
      await expect(handle.next()).resolves.toMatchObject({ done: false, value: { seq } });
    }
    await expect(handle.next()).rejects.toMatchObject({
      name: 'SubscriptionOverflowError',
      maxQueuedEvents: 256,
    });
    await expect(handle.next()).resolves.toMatchObject({ done: true });
  });

  it('carries exact bigint ids through the handle (routing-width oracle)', async () => {
    const router = new SubscriptionRouter();
    const bigSub: SubId = 9007199254740993n;
    const handle = new SubscriptionHandle(bigSub, router);
    // seq u64::MAX arrives on the bigint sub.
    router.route({
      push: 'ready',
      sub: 9007199254740993n,
      seq: 0xffff_ffff_ffff_ffffn,
    });
    const r = await handle.next();
    expect(r.done).toBe(false);
    expect(handle.subId).toBe(9007199254740993n);
    await handle.unsubscribe();
    expect((await handle.next()).done).toBe(true);
  });

  it('decodeData types the raw records bin additively', async () => {
    const router = new SubscriptionRouter();
    const handle = new SubscriptionHandle(5, router);
    const ev = { kind: 'event' as const, seq: 1, data: hex(RECORDS_HEX) };
    const data = handle.decodeData(ev);
    expect(data).toBeDefined();
    expect(data?.variant).toBe('records');
    if (data?.variant === 'records') {
      expect(data.table).toBe('users');
      expect(data.value).toBe(42);
    }
    expect(handle.decodeData({ kind: 'closed', seq: 1 })).toBeUndefined();
  });
});

describe('SubscriptionHandle — replacement must keep the new route', () => {
  it('a replaced handle wakes its waiter done and the replacement receives events', async () => {
    const router = new SubscriptionRouter();
    const first = new SubscriptionHandle(9, router);
    const waiting = first.next(); // waiter registered on the first handle

    // A second handle replaces the first's registration. The raw BigInt
    // alias `9n` normalizes to the same route as `9`.
    const second = new SubscriptionHandle(9n, router);
    // The replacement took the route right away, before any delivery.
    expect(router.has(9)).toBe(true);

    // The first waiter wakes with done (no hang), and the first handle's
    // onDetached did NOT unregister the replacement's route.
    await expect(waiting).resolves.toMatchObject({ done: true });
    expect(router.has(9)).toBe(true);

    router.route({ push: 'event', sub: 9, seq: 1 });
    const got = await second.next();
    expect(got.done).toBe(false);
    expect(got.value.seq).toBe(1);
    // The stale first handle receives nothing further.
    // The first handle should be done after replacement.
    await expect(first.next()).resolves.toMatchObject({ done: true });

    // A stale `return()` on the replaced handle is inert: it closes the
    // stale handle but leaves the replacement's route intact.
    await expect(first.return()).resolves.toMatchObject({ done: true });
    expect(router.has(9)).toBe(true);

    // The replacement still closes normally and unregisters the route.
    await expect(second.return()).resolves.toMatchObject({ done: true });
    expect(router.has(9)).toBe(false);
  });

  it('server Closed still unregisters: the id is marked closed', async () => {
    const router = new SubscriptionRouter();
    const handle = new SubscriptionHandle(10, router);
    router.route({ push: 'event', sub: 10, seq: 0 });
    router.route({ push: 'closed', sub: 10, seq: 1 });
    await expect(handle.next()).resolves.toMatchObject({ done: false, value: { seq: 0 } });
    await expect(handle.next()).rejects.toMatchObject({
      name: 'SubscriptionEndedError',
      reason: { kind: 'closed', seq: 1 },
    });
    expect(router.has(10)).toBe(false);
  });

  it('an unrelated id is untouched by another handle\'s lifecycle', async () => {
    const router = new SubscriptionRouter();
    const a = new SubscriptionHandle(11, router);
    const b = new SubscriptionHandle(12, router);
    await a.return();
    expect(router.has(11)).toBe(false);
    expect(router.has(12)).toBe(true);
    router.route({ push: 'event', sub: 12, seq: 1 });
    const got = await b.next();
    expect(got.done).toBe(false);
    expect(got.value.seq).toBe(1);
  });
});

describe('on(): the callback form', () => {
  it('leaves what the handler throws unhandled', async () => {
    const router = new SubscriptionRouter();
    const handle = new SubscriptionHandle(5, router);
    const previous = process.listeners('unhandledRejection');
    process.removeAllListeners('unhandledRejection');
    try {
      const unhandled = new Promise<unknown>((resolve) => process.once('unhandledRejection', resolve));
      handle.on(() => {
        throw new Error('handler failed');
      });
      router.route({ push: 'event', sub: 5, seq: 1 });
      await expect(unhandled).resolves.toMatchObject({ message: 'handler failed' });
      await expect((await handle.next()).done).toBe(true);
    } finally {
      for (const listener of previous) process.on('unhandledRejection', listener);
    }
  });
});

describe('the Node package: subscriptions of db(name).runLive', () => {
  const require = createRequire(import.meta.url);
  const { liveRouter, closedByCaller } = require('../../../../../shamir-client-node/js/facade/database.js') as {
    liveRouter: (parts: object) => SubscriptionRouter;
    closedByCaller: (client: object) => void;
  };

  /** A native client whose push queue the test ends. */
  function fakeNative() {
    let end!: { lose: (error: Error) => void; close: () => void };
    const frames = new Promise<null>((resolve, reject) => {
      end = { lose: reject, close: () => resolve(null) };
    });
    return {
      end,
      native: {
        openSubscription: () => undefined,
        closeSubscription: () => undefined,
        nextPush: () => frames,
      },
    };
  }

  it('rejects when the connection is lost', async () => {
    const { native, end } = fakeNative();
    const router = liveRouter({ SubscriptionRouter, native, client: {} });
    const waiting = new SubscriptionHandle(1, router).next();
    end.lose(new Error('peer eof'));
    await expect(waiting).rejects.toThrow('peer eof');
  });

  it('ends quietly when the caller closed before the handle was made', async () => {
    const client = {};
    const native = {
      openSubscription: () => {
        throw new Error('client closed');
      },
      closeSubscription: () => undefined,
      nextPush: () => Promise.resolve(null),
    };
    const router = liveRouter({ SubscriptionRouter, native, client });
    closedByCaller(client);
    await expect(new SubscriptionHandle(1, router).next()).resolves.toMatchObject({ done: true });
  });

  it('ends quietly when the caller closes, whichever way the link ends', async () => {
    for (const how of ['lose', 'close'] as const) {
      const { native, end } = fakeNative();
      const client = {};
      const router = liveRouter({ SubscriptionRouter, native, client });
      const waiting = new SubscriptionHandle(1, router).next();
      closedByCaller(client);
      end[how](new Error('peer eof'));
      await expect(waiting).resolves.toMatchObject({ done: true });
    }
  });
});

describe('unsubscribe after a local close (report b25)', () => {
  interface SentBatch { db: string; batch: unknown }

  /** A client that records every unsubscribe batch it is asked to send. */
  function recordingClient(sent: SentBatch[], failFirst = false) {
    let first = true;
    return {
      executeWithTouch: async (db: string, batch: object) => {
        if (failFirst && first) {
          first = false;
          throw new Error('connection lost');
        }
        sent.push({ db, batch });
        return { results: {} };
      },
    } as unknown as import('../client.js').ShamirClient;
  }

  it('return() before unsubscribe() still sends exactly one op', async () => {
    const router = new SubscriptionRouter();
    const sent: SentBatch[] = [];
    const handle = new SubscriptionHandle(21, router, recordingClient(sent), 'shop');
    await expect(handle.return()).resolves.toMatchObject({ done: true });
    expect(router.has(21)).toBe(false); // the local route is gone ...
    await handle.unsubscribe(); // ... the server side is not
    expect(sent).toHaveLength(1);
    expect(sent[0].db).toBe('shop');
    // A repeated unsubscribe after the confirmed success sends nothing.
    await handle.unsubscribe();
    expect(sent).toHaveLength(1);
  });

  it('concurrent unsubscribe calls share one request', async () => {
    const router = new SubscriptionRouter();
    const sent: SentBatch[] = [];
    const handle = new SubscriptionHandle(22, router, recordingClient(sent), 'shop');
    await Promise.all([handle.unsubscribe(), handle.unsubscribe()]);
    expect(sent).toHaveLength(1);
    expect(router.has(22)).toBe(false);
  });

  it('slow-consumer ends with a reason after queued data drains', async () => {
    const router = new SubscriptionRouter();
    const handle = new SubscriptionHandle(98, router, undefined, undefined, undefined, 1);
    router.route({ push: 'event', sub: 98, seq: 0 });
    router.route({ push: 'slow_consumer', sub: 98, seq: 1 });
    expect(router.has(98)).toBe(false);
    await expect(handle.next()).resolves.toMatchObject({ done: false, value: { seq: 0 } });
    await expect(handle.next()).rejects.toMatchObject({
      name: 'SubscriptionEndedError',
      reason: { kind: 'slow_consumer', seq: 1 },
    });
    await expect(handle.next()).resolves.toMatchObject({ done: true });
  });

  it('server close rejects after queued events drain and skips unsubscribe', async () => {
    const router = new SubscriptionRouter();
    const sent: SentBatch[] = [];
    const handle = new SubscriptionHandle(23, router, recordingClient(sent), 'shop');
    router.route({ push: 'event', sub: 23, seq: 0 });
    router.route({ push: 'closed', sub: 23, seq: 1 });
    await expect(handle.next()).resolves.toMatchObject({ done: false, value: { seq: 0 } });
    await expect(handle.next()).rejects.toMatchObject({
      name: 'SubscriptionEndedError',
      reason: { kind: 'closed', seq: 1 },
    });
    await handle.unsubscribe();
    expect(sent).toHaveLength(0);
    await expect(handle.next()).resolves.toMatchObject({ done: true });
  });

  it('a failed request propagates and a retry sends again', async () => {
    const router = new SubscriptionRouter();
    const sent: SentBatch[] = [];
    const handle = new SubscriptionHandle(24, router, recordingClient(sent, true), 'shop');
    await expect(handle.unsubscribe()).rejects.toThrow('connection lost');
    // The failed attempt left the route intact: a retry can go out.
    expect(router.has(24)).toBe(true);
    await handle.unsubscribe();
    expect(sent).toHaveLength(1);
    expect(router.has(24)).toBe(false);
  });

  it('the stop function of on() before unsubscribe() sends the op', async () => {
    const router = new SubscriptionRouter();
    const sent: SentBatch[] = [];
    const handle = new SubscriptionHandle(25, router, recordingClient(sent), 'shop');
    const stop = handle.on(() => {});
    stop();
    await handle.unsubscribe();
    expect(sent).toHaveLength(1);
    expect(router.has(25)).toBe(false);
  });

  it('a handle without client context closes locally as before', async () => {
    const router = new SubscriptionRouter();
    const handle = new SubscriptionHandle(26, router);
    await expect(handle.return()).resolves.toMatchObject({ done: true });
    await expect(handle.unsubscribe()).resolves.toBeUndefined();
    expect((await handle.next()).done).toBe(true);
  });

  it('server closed during a pending local unsubscribe stays quiet', async () => {
    const router = new SubscriptionRouter();
    const sent: SentBatch[] = [];
    let finishRequest!: () => void;
    const client = {
      executeWithTouch: (_db: string, batch: object) => {
        sent.push({ db: 'shop', batch });
        return new Promise<{ results: Record<string, never> }>((resolve) => {
          finishRequest = () => resolve({ results: {} });
        });
      },
    } as unknown as import('../client.js').ShamirClient;
    const handle = new SubscriptionHandle(28, router, client, 'shop');
    const unsubscribing = handle.unsubscribe();
    const waiting = handle.next();
    router.route({ push: 'closed', sub: 28, seq: 1 });
    await expect(waiting).resolves.toMatchObject({ done: true });
    expect(sent).toHaveLength(1);
    finishRequest();
    await expect(unsubscribing).resolves.toBeUndefined();
  });

  it('the local close sequence resolves the waiter, unregisters, and still unsubscribes', async () => {
    const router = new SubscriptionRouter();
    const sent: SentBatch[] = [];
    const handle = new SubscriptionHandle(27, router, recordingClient(sent), 'shop');
    const waiting = handle.next(); // a waiter is parked
    await expect(handle.return()).resolves.toMatchObject({ done: true });
    // The waiter wakes done (no hang), and the local close unregisters the id.
    await expect(waiting).resolves.toMatchObject({ done: true });
    expect(router.has(27)).toBe(false);
    // The route is gone locally but the server side is not: exactly one op.
    await handle.unsubscribe();
    expect(sent).toHaveLength(1);
    expect(sent[0].db).toBe('shop');
  });
});
