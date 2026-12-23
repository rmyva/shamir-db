/**
 * Hostile-input tests for `platform/node.ts` `NodeIpcSocket` (task #2148):
 * reassembly of `[u32_be length][payload]` records over a hostile BYTE
 * STREAM. The IPC class has NO framed producer of its own — `send` is a
 * passthrough write (`node.ts:207-209`) — so every seed here is the exact
 * `[u32_be len][payload]` output of the existing framing producer
 * `WsFramer.send`, fed to the IPC reader as raw stream bytes. All fake
 * `'data'` arrivals are Buffers (split slices included) because the
 * production reader calls `readUInt32BE` (`node.ts:196`).
 */

import { EventEmitter } from 'node:events';
import type { Socket as NetSocket } from 'node:net';
import { afterEach, describe, it, expect, vi } from 'vitest';
import { NodeIpcSocket } from '../../node.js';
import { WsFramer } from '../../../core/protocol/framing.js';
import { ShamirDbError } from '../../../core/support/errors.js';
import type { Socket } from '../../../core/support/platform.js';
import {
  XorShift128,
  diag,
  hexDump,
  randomInputs,
  timed,
  type MutCase,
} from '../../../core/support/__tests__/hostile/prng.js';

class FakeNetSocket extends EventEmitter {
  written: Buffer[] = [];
  destroyed = false;
  write(data: Uint8Array): boolean {
    this.written.push(Buffer.from(data));
    return true;
  }
  end(): void {
    this.emit('close');
  }
  destroy(): void {
    this.destroyed = true;
    this.emit('close');
  }
}

/** Fake WS socket capturing what the `WsFramer.send` producer writes. */
class FakeWsSocket implements Socket {
  sent: Uint8Array[] = [];
  send(data: Uint8Array): void {
    this.sent.push(data);
  }
  onMessage(_h: (data: Uint8Array) => void): void {}
  onClose(_h: (err?: Error) => void): void {}
  close(): Promise<void> {
    return Promise.resolve();
  }
}

function connect(): { net: FakeNetSocket; ipc: NodeIpcSocket; got: Uint8Array[] } {
  const net = new FakeNetSocket();
  const ipc = new NodeIpcSocket(net as unknown as NetSocket);
  const got: Uint8Array[] = [];
  ipc.onMessage((f) => got.push(f));
  return { net, ipc, got };
}

/** Producer seed: the exact `WsFramer.send` output for a PRNG payload. */
function wsSendSeed(rng: XorShift128): Buffer {
  const s = new FakeWsSocket();
  new WsFramer(s).send(rng.bytes(16 + rng.below(32)));
  return Buffer.from(s.sent[0]);
}

const RNG = new XorShift128(0x0def_c0de, 0x243f_6a88, 0xb7e1_5162, 0x7f4a_7c15);
const SEEDS: Buffer[] = [wsSendSeed(RNG), wsSendSeed(RNG), wsSendSeed(RNG)];
const SEED = SEEDS[0];

/** Rewrite the REAL 4-byte u32 prefix of a producer frame to `value`. */
function rewritePrefix(frame: Buffer, value: number): Buffer {
  const b = Buffer.from(frame);
  b.writeUInt32BE(value >>> 0, 0);
  return b;
}

afterEach(() => {
  vi.restoreAllMocks();
});

// ── properties ──────────────────────────────────────────────────────────────

describe('NodeIpcSocket hostile byte stream', () => {
  it('every split point of every producer framed seed: fragmented equals contiguous arrival', () => {
    for (let i = 0; i < SEEDS.length; i++) {
      const seed = SEEDS[i];
      const a = connect();
      a.net.emit('data', seed); // contiguous arrival of the accepted seed
      expect(a.got.length, `seed${i} contiguous seed=${hexDump(seed)}`).toBeGreaterThanOrEqual(1);
      for (let k = 0; k <= seed.length; k++) {
        const b = connect();
        b.net.emit('data', Buffer.from(seed.subarray(0, k)));
        b.net.emit('data', Buffer.from(seed.subarray(k)));
        const c: MutCase = {
          label: `split@${k}`,
          bytes: seed,
          offset: k,
          byte: seed[Math.min(k, seed.length - 1)],
        };
        const msg = `seed${i} ${diag(c, 'fragmented != contiguous')}`;
        expect(b.got.length, msg).toBe(a.got.length);
        expect(Array.from(b.got[0] ?? []), msg).toEqual(Array.from(a.got[0] ?? []));
      }
    }
  }, 2000);

  it('1-byte arrivals of the producer-framed seed copy a LINEAR number of bytes', () => {
    // NOTE: this is a weak proxy oracle only — `Buffer.concat` is not used
    // by the implementation's growable buffer, so it does NOT measure
    // actual input/growth/compaction/frame copies. The real copy-accounting
    // oracle is the `Buffer.prototype.copy` test below.
    // The reader appends into a capacity-doubling buffer and compacts only
    // when the tail cannot fit the next chunk — no `Buffer.concat` of the
    // buffered prefix per arrival. Bound: copied <= 8 * n (n = seed len).
    const c: MutCase = { label: 'concat-copy-1byte-arrivals', bytes: SEED, offset: 0, byte: SEED[0] };
    let copied = 0;
    const original = Buffer.concat.bind(Buffer);
    vi.spyOn(Buffer, 'concat').mockImplementation(((list, total) => {
      for (const b of list) copied += b.length;
      return original(list, total);
    }) as typeof Buffer.concat);
    const { net, got } = connect();
    for (let i = 0; i < SEED.length; i++) {
      net.emit('data', Buffer.from(SEED.subarray(i, i + 1)));
    }
    expect(got.length, diag(c, `delivered ${got.length} frames`)).toBe(1);
    expect(Array.from(got[0]), diag(c, `frame=${hexDump(got[0])}`)).toEqual(Array.from(SEED));
    const n = SEED.length;
    expect(copied, diag(c, `copied=${copied}, linear bound 8*n=${8 * n} (n=${n})`))
      .toBeLessThanOrEqual(8 * n);
  }, 2000);

  it('producer prefix rewritten to 2^32-1 is refused with a typed close, growth bounded', () => {
    // TRANSPORT_UNIX.md §2: pre-auth frames are capped at 4 KiB. A prefix
    // declaring 2^32-1 is refused the moment the length prefix arrives:
    // the socket is destroyed, close handlers receive a typed
    // `ShamirDbError` (forwarded by `WsFramer` to pending `recv()`), and
    // growth stays bounded — sampled after EVERY arrival; NOTE: before/
    // after samples cannot prove a transient allocation never occurred
    // between samples.
    const c: MutCase = {
      label: 'prefix-rewritten-u32max-refused',
      bytes: rewritePrefix(SEED, 0xffffffff),
      offset: 0,
      byte: 0xff,
    };
    const { net, got, ipc } = connect();
    let closeErr: Error | undefined;
    ipc.onClose((err) => {
      closeErr = err;
    });
    // Baseline is captured BEFORE the initial 4-byte prefix arrives, so the
    // prefix buffering itself is included in the growth measurement.
    const base = process.memoryUsage();
    net.emit('data', rewritePrefix(SEED, 0xffffffff).subarray(0, 4));
    expect(got.length, diag(c, 'delivered without the declared body')).toBe(0);
    expect(closeErr instanceof ShamirDbError, diag(c, `closeErr=${closeErr}`)).toBe(true);
    expect(
      (closeErr as ShamirDbError | undefined)?.code,
      diag(c, `code=${closeErr && (closeErr as ShamirDbError).code}`),
    ).toBe('invalid_request');
    let maxHeapGrowth = 0;
    let maxAbGrowth = 0;
    const sample = () => {
      const m = process.memoryUsage();
      maxHeapGrowth = Math.max(maxHeapGrowth, m.heapUsed - base.heapUsed);
      maxAbGrowth = Math.max(maxAbGrowth, m.arrayBuffers - base.arrayBuffers);
    };
    sample(); // immediately after the initial prefix
    for (let i = 0; i < 2000; i++) {
      net.emit('data', Buffer.alloc(8));
      sample(); // immediately after EACH subsequent arrival
    }
    expect(got.length, diag(c, 'oversized prefix completed a frame')).toBe(0);
    // Only 16 KiB were supplied: max observed growth must stay far below the
    // declared 2^32-1. External buffers (the declared body would live there)
    // stay under 1 MiB; `heapUsed` also counts the 2000 sampler objects and
    // collector timing (measured 1.4 MB on a quiet run), so its bound is
    // 8 MiB, like the sibling framing tests — 512x below the declared 4 GiB.
    expect(maxHeapGrowth, diag(c, `max heapUsed growth ${maxHeapGrowth}`)).toBeLessThan(
      8 * 1024 * 1024,
    );
    expect(maxAbGrowth, diag(c, `max arrayBuffers growth ${maxAbGrowth}`)).toBeLessThan(1024 * 1024);
  }, 2000);

  it('pseudo-random byte streams: no throw, frames always complete', () => {
    const cases = randomInputs(RNG, 200, 256);
    const { net, got } = connect();
    for (const c of cases) {
      const before = got.length;
      timed(c, (bytes) => {
        net.emit('data', Buffer.from(bytes));
        return 'ok';
      });
      for (const f of got.slice(before)) {
        expect(f.length, diag(c, `short frame ${hexDump(f)}`)).toBeGreaterThanOrEqual(4);
        const declared = Buffer.from(f).readUInt32BE(0);
        expect(f.length, diag(c, `declared=${declared} actual=${f.length} frame=${hexDump(f)}`))
          .toBe(4 + declared);
      }
    }
  }, 2000);

  it('large frames: EVERY implementation copy counted via Buffer.prototype.copy stays <= 4x framed bytes', () => {
    // Real copy-accounting oracle: `Buffer.prototype.copy` is the single
    // mechanism the implementation uses for input append, buffer growth,
    // compaction, and (since frame delivery is `Buffer.alloc` + `.copy`)
    // output framing. For this exact arrival sequence the count is
    // deterministic:
    //   input copies:        4000 (f1 1-by-1) + 1024 (chunk) + 4984 (f2 1-by-1) = 10008
    //   growth copy:         4000 (4096-capacity buffer cannot fit the 1024-byte chunk)
    //   compaction copy:     3188 (8192-capacity storage full: the f2 tail is
    //                        20 unread bytes and 3168 one-byte inputs have
    //                        landed after it, so used = 20 + 3168 = 3188 when
    //                        writePos hits the 8192 capacity edge and the next
    //                        one-byte arrival triggers the move — readPos=5004,
    //                        writePos=8192, so exactly 3188 bytes are copied)
    //   frame output copies: 5004 + 5004 = 10008
    //   TOTAL = 27204 <= 4 * (5004 + 5004) = 40032
    const frame = (fill: number): Buffer => {
      const b = Buffer.alloc(4 + 5000);
      b.writeUInt32BE(5000, 0);
      b.fill(fill, 4);
      return b;
    };
    const f1 = frame(0xa1);
    const f2 = frame(0xb2);
    // Prebuild ALL input chunks BEFORE the spy is installed, so fixture
    // assembly (Buffer.concat → Buffer.copy internally, single-byte
    // Buffer.from slices) cannot pollute the instrumented `copied` count.
    // The 1024-byte middle chunk is assembled with Buffer.alloc + two explicit
    // `.copy` calls against the real prototype.
    const singleByteChunks: Buffer[] = [];
    for (let i = 0; i < 4000; i++) {
      const b = Buffer.alloc(1);
      f1.copy(b, 0, i, i + 1);
      singleByteChunks.push(b);
    }
    for (let i = 20; i < f2.length; i++) {
      const b = Buffer.alloc(1);
      f2.copy(b, 0, i, i + 1);
      singleByteChunks.push(b);
    }
    const middle = Buffer.alloc(1024);
    f1.copy(middle, 0, 4000, f1.length); // 1004 bytes: rest of frame1
    f2.copy(middle, 1004, 0, 20); // 20 bytes: frame2 prefix
    const { net, got, ipc } = connect();
    ipc.markAuthenticated(); // frames exceed the 4 KiB pre-auth ceiling
    let copied = 0;
    const origCopy = Buffer.prototype.copy;
    vi.spyOn(Buffer.prototype, 'copy').mockImplementation(
      // Strict TS: Vitest's mockImplementation expects
      // `(...args: unknown[]) => unknown`. Declare exactly that shape
      // (`this: unknown`, rest `unknown[]`) and narrow at runtime — no casts.
      function (this: unknown, ...args: unknown[]): number {
        if (!Buffer.isBuffer(this)) throw new Error('copy receiver must be a Buffer');
        const self: Buffer = this;
        if (args.length < 1 || args.length > 4 || !(args[0] instanceof Uint8Array))
          throw new Error(`unexpected copy args: ${args.length}`);
        const target = args[0];
        const targetStart = typeof args[1] === 'number' ? args[1] : undefined;
        const sourceStart = typeof args[2] === 'number' ? args[2] : undefined;
        const sourceEnd = typeof args[3] === 'number' ? args[3] : undefined;
        const start = sourceStart ?? 0;
        const end = sourceEnd ?? self.length;
        copied += Math.max(0, end - start);
        return origCopy.call(self, target, targetStart, sourceStart, sourceEnd);
      },
    );
    // Phase 1: first 4000 bytes of frame1 one-by-one (no completion yet).
    for (let i = 0; i < 4000; i++) net.emit('data', singleByteChunks[i]);
    expect(got.length).toBe(0);
    // Phase 2: rest of frame1 (1004 bytes) + first 20 bytes of frame2 as ONE
    // chunk — forces growth while a prefix is buffered and leaves a tail.
    net.emit('data', middle);
    expect(got.length).toBe(1);
    expect(Array.from(got[0])).toEqual(Array.from(f1));
    // Phase 3: remaining 4984 bytes of frame2 one-by-one — forces compaction
    // once the 8192-byte storage is exhausted with frame2's prefix buffered.
    for (let i = 4000; i < singleByteChunks.length; i++) net.emit('data', singleByteChunks[i]);
    expect(got.length).toBe(2);
    expect(Array.from(got[1])).toEqual(Array.from(f2));
    expect(copied, `exact copy accounting: copied=${copied}, expected 27204`).toBe(27204);
    expect(copied).toBeLessThanOrEqual(4 * (f1.length + f2.length));
  }, 2000);

  it('single frame over initial capacity, ONE byte per chunk: exact copy count 14104', () => {
    // Independent actual-copy accounting oracle for the simplest shape:
    // ONE 5000-payload frame (5004 framed bytes) fed strictly one byte per
    // chunk against the fresh 4096-capacity buffer. Every chunk is a
    // Buffer.subarray slice PREBUILT before the spy is installed, so no
    // fixture assembly pollutes the instrumented count. Deterministic
    // accounting:
    //   input append copies: 5004 (one 1-byte copy per arrival)
    //   growth copy:         4096 (after 4096 one-byte appends writePos
    //                        hits capacity; the 4097th byte forces a
    //                        doubling to 8192 and moves the 4096 used
    //                        bytes; no compaction — readPos stays 0 since
    //                        no frame completes until the end)
    //   output copy:         5004 (frame delivery copies the whole frame)
    //   TOTAL = 14104 <= 4 * 5004 = 20016
    const f = Buffer.alloc(5004);
    f.writeUInt32BE(5000, 0);
    f.fill(0xc3, 4);
    const chunks: Buffer[] = [];
    for (let i = 0; i < 5004; i++) chunks.push(f.subarray(i, i + 1));
    const { net, got, ipc } = connect();
    ipc.markAuthenticated(); // 5004-byte frame exceeds the 4 KiB pre-auth ceiling
    let copied = 0;
    const origCopy = Buffer.prototype.copy;
    vi.spyOn(Buffer.prototype, 'copy').mockImplementation(
      // Strict TS: Vitest's mockImplementation expects
      // `(...args: unknown[]) => unknown`. Declare exactly that shape
      // (`this: unknown`, rest `unknown[]`) and narrow at runtime — no casts.
      function (this: unknown, ...args: unknown[]): number {
        if (!Buffer.isBuffer(this)) throw new Error('copy receiver must be a Buffer');
        const self: Buffer = this;
        if (args.length < 1 || args.length > 4 || !(args[0] instanceof Uint8Array))
          throw new Error(`unexpected copy args: ${args.length}`);
        const target = args[0];
        const targetStart = typeof args[1] === 'number' ? args[1] : undefined;
        const sourceStart = typeof args[2] === 'number' ? args[2] : undefined;
        const sourceEnd = typeof args[3] === 'number' ? args[3] : undefined;
        const start = sourceStart ?? 0;
        const end = sourceEnd ?? self.length;
        copied += Math.max(0, end - start);
        return origCopy.call(self, target, targetStart, sourceStart, sourceEnd);
      },
    );
    for (const chunk of chunks) net.emit('data', chunk);
    expect(got.length).toBe(1);
    expect(Array.from(got[0])).toEqual(Array.from(f));
    expect(copied, `exact copy accounting: copied=${copied}, expected 14104`).toBe(14104);
    expect(copied).toBeLessThanOrEqual(4 * f.length);
  }, 2000);
});

