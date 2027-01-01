import { describe, it, expect, vi } from 'vitest';
import { readFileSync } from 'node:fs';
import { SubscriptionRouter } from '../subscription-router.js';
import { SubscriptionHandle } from '../subscription-handle.js';
import type { PushEnvelope, SubId } from '../../types/stream/subscribe.js';
import type { SubscriptionEvent } from '../subscription-router.js';
import { decodePush } from '../../support/wire-dict/adapters/impl/c4k/subscription/push.js';

const hexToBytes = (s: string): Uint8Array =>
  Uint8Array.from((s.match(/.{2}/g) as string[]).map((h) => parseInt(h, 16)));

// Shared lane-1 vector literals (envelope_tests.rs, mirrored in
// push.test.ts): Event / Gap / Closed-same-seq / routing width (sub
// 2^53+1, seq u64::MAX).
const EVENT_HEX = '8400000101020203c403010203';
const GAP_HEX = '840001010102640432';
const CLOSED_SAME_SEQ_HEX = '83000401010264';
const ROUTING_WIDTH_HEX = '83000301cf002000000000000102cfffffffffffffffff';

/** Decode a shared vector literal into the router's named envelope. */
function pushFromLiteral(hexStr: string): PushEnvelope {
  const push = decodePush(hexToBytes(hexStr));
  return {
    push: push.kind,
    sub: push.sub,
    seq: push.seq,
    ...(push.data !== undefined ? { data: push.data } : {}),
    ...(push.gapAt !== undefined ? { gap_at: push.gapAt } : {}),
  };
}

describe('SubscriptionRouter', () => {
  it('detaches every handler although one throws on detach', () => {
    const router = new SubscriptionRouter();
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
    const lost = new Error('lost');
    const seen: Array<Error | undefined> = [];
    router.register(1, {
      onEvent: () => {},
      onDetached: () => {
        throw new Error('handler bug');
      },
    });
    router.register(2, { onEvent: () => {}, onDetached: (error) => seen.push(error) });

    expect(() => router.end(lost)).not.toThrow();
    expect(seen).toEqual([lost]);
    warn.mockRestore();
  });

  it('routes event to registered handler', () => {
    const router = new SubscriptionRouter();
    const received: SubscriptionEvent[] = [];
    router.register(1, (ev) => received.push(ev));

    const envelope: PushEnvelope = {
      push: 'event',
      sub: 1,
      seq: 0,
      data: new Uint8Array([1, 2, 3]),
    };
    const handled = router.route(envelope);

    expect(handled).toBe(true);
    expect(received).toHaveLength(1);
    expect(received[0]).toEqual({
      kind: 'event',
      seq: 0,
      data: new Uint8Array([1, 2, 3]),
      gap_at: undefined,
    });
  });

  it('buffers early pushes and flushes on register', () => {
    const router = new SubscriptionRouter();

    router.route({ push: 'event', sub: 5, seq: 0 });
    router.route({ push: 'event', sub: 5, seq: 1 });

    const received: SubscriptionEvent[] = [];
    router.register(5, (ev) => received.push(ev));

    expect(received).toHaveLength(2);
    expect(received[0].seq).toBe(0);
    expect(received[1].seq).toBe(1);
  });

  it('routes multiple subs independently', () => {
    const router = new SubscriptionRouter();
    const eventsA: SubscriptionEvent[] = [];
    const eventsB: SubscriptionEvent[] = [];
    router.register(1, (ev) => eventsA.push(ev));
    router.register(2, (ev) => eventsB.push(ev));

    router.route({ push: 'event', sub: 1, seq: 0 });
    router.route({ push: 'event', sub: 2, seq: 0 });
    router.route({ push: 'event', sub: 1, seq: 1 });

    expect(eventsA).toHaveLength(2);
    expect(eventsB).toHaveLength(1);
  });

  it('unregister stops delivery', () => {
    const router = new SubscriptionRouter();
    const received: SubscriptionEvent[] = [];
    router.register(3, (ev) => received.push(ev));

    router.route({ push: 'event', sub: 3, seq: 0 });
    router.unregister(3);
    router.route({ push: 'event', sub: 3, seq: 1 });

    expect(received).toHaveLength(1);
  });

  it('delivers closed event normally', () => {
    const router = new SubscriptionRouter();
    const received: SubscriptionEvent[] = [];
    router.register(7, (ev) => received.push(ev));

    router.route({ push: 'closed', sub: 7, seq: 4 });

    expect(received).toHaveLength(1);
    expect(received[0].kind).toBe('closed');
  });

  it('caps earlyBuffer at 256 entries per sub and reports overflow after the prefix', async () => {
    const router = new SubscriptionRouter();
    for (let i = 0; i < 257; i++) {
      router.route({ push: 'event', sub: 99, seq: i });
    }
    const sent: unknown[] = [];
    const client = {
      executeWithTouch: async (_db: string, batch: object) => {
        sent.push(batch);
        return { results: {} };
      },
    } as unknown as import('../client.js').ShamirClient;
    const handle = new SubscriptionHandle(99, router, client, 'shop', undefined, 512);

    // The early buffer retained the prefix; its dropped tail closes the handle
    // with overflow only after all retained events have been yielded.
    expect(handle.maxQueuedEvents).toBe(512);
    expect(router.has(99)).toBe(false);
    for (let seq = 0; seq < 256; seq += 1) {
      await expect(handle.next()).resolves.toMatchObject({ done: false, value: { seq } });
    }
    await expect(handle.next()).rejects.toMatchObject({
      name: 'SubscriptionOverflowError',
      maxQueuedEvents: 512,
    });
    expect((router as unknown as { earlyOverflowSubs: Set<SubId> }).earlyOverflowSubs.size).toBe(0);
    await expect(handle.next()).resolves.toMatchObject({ done: true });

    // Nothing after the gap is delivered, but the server-owned id can still
    // be explicitly unsubscribed after this local overflow close.
    router.route({ push: 'event', sub: 99, seq: 257 });
    await handle.unsubscribe();
    expect(router.has(99)).toBe(false);
    expect(sent).toHaveLength(1);
  });

  it('reports aggregate early overflow after the retained per-id prefix', async () => {
    const router = new SubscriptionRouter();
    for (let seq = 0; seq < 200; seq += 1) {
      router.route({ push: 'event', sub: 4, seq });
    }
    // 200 + 4 * 206 fills the aggregate cap while each individual buffer
    // remains below its per-sub cap; the next sub-4 frame is the lost tail.
    for (let sub = 0; sub < 4; sub += 1) {
      for (let seq = 0; seq < 206; seq += 1) {
        router.route({ push: 'event', sub, seq });
      }
    }
    router.route({ push: 'event', sub: 4, seq: 200 });
    const handle = new SubscriptionHandle(4, router, undefined, undefined, undefined, 512);

    for (let seq = 0; seq < 200; seq += 1) {
      await expect(handle.next()).resolves.toMatchObject({ done: false, value: { seq } });
    }
    await expect(handle.next()).rejects.toMatchObject({
      name: 'SubscriptionOverflowError',
      maxQueuedEvents: 512,
    });
    router.route({ push: 'event', sub: 4, seq: 201 });
    await expect(handle.next()).resolves.toMatchObject({ done: true });
    expect(router.has(4)).toBe(false);
  });

  it('reports early byte-budget overflow to the later handle', async () => {
    const router = new SubscriptionRouter();
    const half = new Uint8Array(16 * 1024 * 1024);
    router.route({ push: 'event', sub: 60, seq: 0, data: half });
    router.route({ push: 'event', sub: 61, seq: 0, data: half });
    router.route({ push: 'event', sub: 62, seq: 0, data: new Uint8Array(1) });
    const handle = new SubscriptionHandle(62, router, undefined, undefined, undefined, 512);

    await expect(handle.next()).rejects.toMatchObject({
      name: 'SubscriptionOverflowError',
      maxQueuedEvents: 512,
    });
    expect(router.has(62)).toBe(false);
    expect((router as unknown as { earlyBytes: number }).earlyBytes).toBe(32 * 1024 * 1024);
  });

  it('drops early overflow marks on end and preserves retained prefix then detach', async () => {
    const router = new SubscriptionRouter();
    router.route({ push: 'event', sub: 102, seq: 0 });
    for (let seq = 1; seq <= 256; seq += 1) {
      router.route({ push: 'event', sub: 102, seq });
    }
    const lost = new Error('connection lost');
    router.end(lost);
    const handle = new SubscriptionHandle(102, router, undefined, undefined, undefined, 512);
    for (let seq = 0; seq <= 255; seq += 1) {
      await expect(handle.next()).resolves.toMatchObject({ done: false, value: { seq } });
    }
    await expect(handle.next()).rejects.toMatchObject({
      name: 'SubscriptionOverflowError',
      maxQueuedEvents: 512,
    });
    expect((router as unknown as { earlyOverflowSubs: Set<SubId> }).earlyOverflowSubs.size).toBe(0);
  });

  it('clear() removes overflow marks and ends a later registered handle quietly', async () => {
    const router = new SubscriptionRouter();
    for (let seq = 0; seq <= 256; seq += 1) {
      router.route({ push: 'event', sub: 101, seq });
    }
    router.clear();
    const handle = new SubscriptionHandle(101, router, undefined, undefined, undefined, 512);
    router.route({ push: 'event', sub: 101, seq: 257 });
    await expect(handle.next()).resolves.toMatchObject({ done: false, value: { seq: 257 } });
    expect((router as unknown as { earlyOverflowSubs: Set<SubId> }).earlyOverflowSubs.size).toBe(0);
  });

  it('clear() wipes all state', () => {
    const router = new SubscriptionRouter();
    const received: SubscriptionEvent[] = [];
    router.register(1, (ev) => received.push(ev));
    router.route({ push: 'event', sub: 2, seq: 0 }); // buffered

    router.clear();

    // Handler gone
    router.route({ push: 'event', sub: 1, seq: 0 });
    expect(received).toHaveLength(0);

    // Buffer gone — registering now yields nothing
    const received2: SubscriptionEvent[] = [];
    router.register(2, (ev) => received2.push(ev));
    expect(received2).toHaveLength(0);
  });
});


describe('SubscriptionRouter — numeric routing and bounds (report 451 §3)', () => {
  it('routes the routing-width oracle with exact bigint ids and FIFO preserved', () => {
    const router = new SubscriptionRouter();
    const bigSub: SubId = 9007199254740993n; // 2^53 + 1
    const received: SubscriptionEvent[] = [];
    router.register(bigSub, (ev) => received.push(ev));

    // A safe-number sub interleaved with the bigint one: no Number collision.
    router.route(pushFromLiteral(EVENT_HEX)); // sub 1
    router.route(pushFromLiteral(ROUTING_WIDTH_HEX)); // sub 2^53+1, seq u64::MAX
    router.route({ push: 'event', sub: bigSub, seq: 0n });

    expect(received).toHaveLength(2);
    expect(received[0].seq).toBe(0xffff_ffff_ffff_ffffn);
    // seq 0n normalizes to the safe number 0 (the shared normalizer keeps
    // the bigint width ONLY past Number.MAX_SAFE_INTEGER).
    expect(received[1].seq).toBe(0);
    expect(router.has(bigSub)).toBe(true);
    // A lossy Number projection is REFUSED, never silently aliased
    // (report 451 §2: the unsafe 2^53+1 number throws, it does not match).
    expect(() => router.has(9007199254740993)).toThrow(RangeError);
  });

  it('caps the AGGREGATE early buffer at 1024 (drop NEW, observable)', () => {
    const router = new SubscriptionRouter();
    const dropped: Array<[SubId, number]> = [];
    router.onOverflow = (sub, total) => dropped.push([sub, total]);
    const origWarn = console.warn;
    console.warn = () => {};
    try {
      // 5 subs x 205 = 1025 frames; each per-sub buffer stays under 256.
      for (let sub = 0; sub < 5; sub++) {
        for (let i = 0; i < 205; i++) {
          router.route({ push: 'event', sub, seq: i });
        }
      }
    } finally {
      console.warn = origWarn;
    }
    expect(router.earlyDropped).toBe(1);
    expect(dropped).toHaveLength(1);
    // FIFO kept for the retained frames.
    const received: SubscriptionEvent[] = [];
    router.register(4, (ev) => received.push(ev));
    expect(received).toHaveLength(204);
    expect(received[0].seq).toBe(0);
    expect(received[203].seq).toBe(203);
  });

  it('delivers the queued Gap before server Closed rejects and never resurrects the sub', async () => {
    const router = new SubscriptionRouter();
    // Gap then Closed buffered before registration (report 451 §3).
    router.route(pushFromLiteral(GAP_HEX)); // sub 1 seq100 gap_at50
    router.route(pushFromLiteral(CLOSED_SAME_SEQ_HEX)); // sub 1 seq100 closed
    const seen: string[] = [];
    const handle = new SubscriptionHandle(1, router);
    const consumer = (async () => {
      for await (const ev of handle) seen.push(ev.kind);
    })();
    // The first registration flushes the queue into the handle; a SECOND
    // registration of the same sub afterwards must not resurrect it.
    router.register(1, (ev) => seen.push('router:' + ev.kind));
    await expect(consumer).rejects.toMatchObject({
      name: 'SubscriptionEndedError',
      reason: { kind: 'closed', seq: 100 },
    });
    // The terminal Closed is NOT delivered as an event; the queued Gap was delivered first.
    expect(seen).toEqual(['gap']);
    expect(await handle.next()).toEqual({ value: undefined, done: true });
  });

  it('retains early Closed beyond the per-id frame cap, then rejects after draining', async () => {
    const router = new SubscriptionRouter();
    for (let seq = 0; seq < 256; seq += 1) router.route({ push: 'event', sub: 8000, seq });
    router.route({ push: 'closed', sub: 8000, seq: 256 });
    const handle = new SubscriptionHandle(8000, router);
    expect(router.has(8000)).toBe(false);
    for (let seq = 0; seq < 256; seq += 1) {
      const step = await handle.next();
      expect(step).toMatchObject({ done: false, value: { seq, kind: 'event' } });
    }
    await expect(handle.next()).rejects.toMatchObject({
      name: 'SubscriptionEndedError',
      reason: { kind: 'closed', seq: 256 },
    });
    expect((router as unknown as { earlyFrames: number }).earlyFrames).toBe(0);
    expect((router as unknown as { earlyBytes: number }).earlyBytes).toBe(0);
  });

  it('caps terminal-only ids: duplicates are accepted at the limit, new ids are rejected', () => {
    const router = new SubscriptionRouter();
    for (let sub = 0; sub < 1024; sub += 1) {
      expect(router.route({ push: 'closed', sub, seq: 0 })).toBe(true);
    }
    expect(router.route({ push: 'closed', sub: 0, seq: 1 })).toBe(true);
    expect(router.route({ push: 'closed', sub: 1024, seq: 0 })).toBe(false);
  });

  it('retains a terminal past the aggregate cap and bounds terminal-only ids', () => {
    const router = new SubscriptionRouter();
    for (let sub = 0; sub < 1024; sub += 1) router.route({ push: 'event', sub, seq: 0 });
    for (let sub = 10_000; sub < 11_023; sub += 1) router.route({ push: 'closed', sub, seq: 0 });
    router.route({ push: 'closed', sub: 5000, seq: 1 });
    const got: SubscriptionEvent[] = [];
    router.register(5000, ev => got.push(ev));
    expect(got.map(ev => ev.kind)).toEqual(['closed']);
    const terminalOnly = (router as unknown as { terminalOnlySubs: Set<SubId> }).terminalOnlySubs;
    expect(terminalOnly.size).toBe(1023);
    router.register(10_001, ev => got.push(ev));
    expect(got.map(ev => ev.kind)).toEqual(['closed', 'closed']);
    expect(terminalOnly.size).toBe(1022);
    expect((router as unknown as { earlyBytes: number }).earlyBytes).toBe(0);
  });

  it('remembers an early terminal after budget exhaustion without retaining bytes', () => {
    const router = new SubscriptionRouter();
    const half = new Uint8Array(16 * 1024 * 1024);
    router.route({ push: 'event', sub: 60, seq: 0, data: half });
    router.route({ push: 'event', sub: 61, seq: 0, data: half });
    router.route({ push: 'closed', sub: 62, seq: 1, data: half });
    const got: SubscriptionEvent[] = [];
    router.register(62, ev => got.push(ev));
    expect(got).toHaveLength(1);
    expect(got[0].kind).toBe('closed');
    expect(got[0].data).toBeUndefined();
    expect((router as unknown as { earlyBytes: number }).earlyBytes).toBe(32 * 1024 * 1024);
  });

  it('stops flushing when the handler detaches itself mid-queue', () => {
    const router = new SubscriptionRouter();
    router.route({ push: 'closed', sub: 9, seq: 0 });
    router.route({ push: 'event', sub: 9, seq: 1 });
    const seen: SubscriptionEvent[] = [];
    router.register(9, (ev) => {
      seen.push(ev);
      router.unregister(9); // self-detach inside the flush
    });
    expect(seen).toHaveLength(1);
    expect(seen[0].kind).toBe('closed');
  });
});

describe('SubscriptionRouter, late events and the early budget', () => {
  const sizeOf = (router: SubscriptionRouter): number =>
    (router as unknown as { earlyBuffer: Map<SubId, unknown> }).earlyBuffer.size;

  // Old code: a dropped sub left no mark, its late events filled the budget.
  it('discards late events of unregistered subs outside the budget', () => {
    const router = new SubscriptionRouter();
    for (let sub = 1; sub <= 4; sub += 1) {
      router.register(sub, () => {});
      router.unregister(sub);
      for (let seq = 0; seq < 256; seq += 1) router.route({ push: 'event', sub, seq });
    }
    router.route({ push: 'event', sub: 50, seq: 7 });
    const received: SubscriptionEvent[] = [];
    router.register(50, (ev) => received.push(ev));
    expect(received.map((ev) => ev.seq)).toEqual([7]);
    // A new registration of a closed number takes the mark away.
    router.register(1, (ev) => received.push(ev));
    router.route({ push: 'event', sub: 1, seq: 9 });
    expect(received.map((ev) => ev.seq)).toEqual([7, 9]);
  });

  it('keeps the latest 1024 marks', () => {
    const router = new SubscriptionRouter();
    for (let sub = 0; sub <= 1024; sub += 1) router.unregister(sub);
    router.route({ push: 'event', sub: 1, seq: 0 });
    expect(sizeOf(router)).toBe(0);
    router.route({ push: 'event', sub: 0, seq: 0 });
    expect(sizeOf(router)).toBe(1);
  });

  // Old code created the entry before it looked at the limit.
  it('creates no entry past the aggregate limit and writes no console line', () => {
    const router = new SubscriptionRouter();
    const warn = vi.spyOn(console, 'warn');
    for (let sub = 0; sub < 10_000; sub += 1) router.route({ push: 'event', sub, seq: 0 });
    expect(sizeOf(router)).toBe(1024);
    expect(router.earlyDropped).toBe(10_000 - 1024);
    expect(warn).not.toHaveBeenCalled();
    warn.mockRestore();
  });

  it('counts data bytes in the budget', () => {
    const router = new SubscriptionRouter();
    const half = new Uint8Array(16 * 1024 * 1024);
    router.route({ push: 'event', sub: 1, seq: 0, data: half });
    router.route({ push: 'event', sub: 2, seq: 0, data: half });
    router.route({ push: 'event', sub: 3, seq: 0, data: new Uint8Array(1) });
    expect(sizeOf(router)).toBe(2);
    router.register(1, () => {});
    router.route({ push: 'event', sub: 3, seq: 1, data: new Uint8Array(1) });
    router.route({ push: 'event', sub: 4, seq: 0, data: new Uint8Array(1) });
    expect(sizeOf(router)).toBe(2);
    expect(router.earlyDropped).toBe(2);
  });
});

const SRC = new URL('../../../', import.meta.url);

const readSrc = (rel: string): string => readFileSync(new URL(rel, SRC), 'utf8');

/**
 * Audit 5 item 36.5: the five surface names the Node binding reaches stay
 * exported but are documented `@internal`. This drift-guard pins both
 * halves: the export must exist, and every public declaration of the five
 * names must carry the `@internal` TSDoc tag.
 */
describe('internal-marked surface', () => {
  it('SubscriptionRouter stays exported and is @internal on the class', () => {
    expect(SubscriptionRouter).toBeTypeOf('function');
    expect(readSrc('index.ts')).toContain(
      "export { SubscriptionRouter } from './core/client/subscription-router.js';",
    );
    const source = readSrc('core/client/subscription-router.ts');
    const at = source.indexOf('export class SubscriptionRouter');
    expect(at, 'class declaration found').toBeGreaterThan(-1);
    const docStart = source.lastIndexOf('/**', at);
    expect(docStart).toBeGreaterThan(-1);
    expect(source.slice(docStart, at), 'doc directly above the class').toContain(
      '@internal',
    );
    expect(source.slice(0, docStart), 'file doc carries no @internal').not.toContain(
      '@internal',
    );
  });

  it('ShamirClient.executeWithTouch / probeCursorOp / pushNamer / hmacTagHex are @internal', () => {
    const source = readSrc('core/client/client.ts');
    for (const [name, signature] of [
      ['executeWithTouch', 'executeWithTouch(db: string'],
      ['probeCursorOp', 'async probeCursorOp('],
      ['pushNamer', 'pushNamer(db: string, op: object)'],
      ['hmacTagHex', 'hmacTagHex(canonical: Uint8Array): string'],
    ] as const) {
      const at = source.indexOf(signature);
      expect(at, `${name} declaration found`).toBeGreaterThan(-1);
      const docStart = source.lastIndexOf('/**', at);
      expect(source.slice(docStart, at), `${name} doc`).toContain('@internal');
    }
  });

  it('the inner pushNamer relays are @internal too', () => {
    expect(readSrc('core/client/api/channel.ts')).toMatch(
      /@internal[^*]*See `NumericSession\.pushNamer`/,
    );
    expect(readSrc('core/support/dictionary/numeric/session.ts')).toMatch(
      /@internal[\s\S]*?\*\/\s*\n\s*pushNamer\(/,
    );
  });
});
