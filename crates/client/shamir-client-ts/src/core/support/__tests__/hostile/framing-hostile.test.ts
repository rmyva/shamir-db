/**
 * Hostile-input tests for `core/protocol/framing.ts` (task #2148).
 *
 * All fuzz seeds come from the module's own producers: `encode` and
 * `WsFramer.send`. Properties: value-or-library-refusal (never other RangeError,
 * TypeError or undefined), per-case termination, length preflight before
 * proportional allocation, round-trip of accepted seeds, hostile
 * single-message arrivals for `WsFramer.onBinary`, and over-declared
 * u32max frames never being delivered.
 *
 */

import { describe, it, expect } from 'vitest';
import { DecodeError } from '@msgpack/msgpack';
import { encode, decode, WsFramer } from '../../../protocol/framing.js';
import type { Socket } from '../../platform.js';
import {
  XorShift128,
  diag,
  hexDump,
  prefixes,
  replacements,
  inflations,
  randomInputs,
  timed,
  type MutCase,
} from './prng.js';

// ── producers ───────────────────────────────────────────────────────────────

/** Deterministic value tree built from the PRNG — never hand-typed bytes. */
function producerValue(rng: XorShift128): unknown {
  const strs = ['alpha', 'beta', 'gamma'];
  const bin = new Uint8Array(6);
  for (let i = 0; i < 6; i++) bin[i] = rng.byte();
  return {
    a: BigInt(rng.below(0x0fff_ffff)),
    b: rng.below(200) - 100,
    c: strs[rng.below(3)],
    d: [true, null, rng.byte()],
    e: { f: 'x'.repeat(1 + rng.below(6)), g: bin },
    ts: 5_000_000_000n, // outside u32 → promoteWideInts path
  };
}

/** `encode` producer seeds (≤ ~90 bytes so every prefix/offset is covered). */
const SEED_IDS = [0x1111_1111, 0x2222_2222, 0x3333_3333];
const ENCODE_SEEDS: Uint8Array[] = SEED_IDS.map(
  (s) => encode(producerValue(new XorShift128(s))),
);

/** Minimal fake Socket capturing what `WsFramer.send` writes. */
class FakeSocket implements Socket {
  sent: Uint8Array[] = [];
  private handler?: (data: Uint8Array) => void;
  private closeHandler?: (err?: Error) => void;

  send(data: Uint8Array): void {
    this.sent.push(data);
  }
  onMessage(h: (data: Uint8Array) => void): void {
    this.handler = h;
  }
  onClose(h: (err?: Error) => void): void {
    this.closeHandler = h;
  }
  close(): Promise<void> {
    return Promise.resolve();
  }
  deliver(bytes: Uint8Array): void {
    this.handler?.(bytes);
  }
}

/** `WsFramer.send` producer seed: the exact `[u32_be len][payload]` frame. */
function wsSendSeed(payload: Uint8Array): Uint8Array {
  const s = new FakeSocket();
  new WsFramer(s).send(payload);
  return s.sent[0];
}

const RNG = new XorShift128(0x0def_aced, 0x243f_6a88, 0xb7e1_5162, 0x7f4a_7c15);
const SEND_SEEDS: Uint8Array[] = [
  ...ENCODE_SEEDS.map((p) => wsSendSeed(p)),
  wsSendSeed(RNG.bytes(24)),
  wsSendSeed(new Uint8Array(0)),
];

/** Strip the 4-byte framing prefix: the payload `decode()` consumes. */
function payloads(frames: Uint8Array[]): Uint8Array[] {
  return frames.map((f) => f.subarray(4));
}

/** Producer seeds whose FIRST msgpack header is a str or bin header. */
const STR_SEED = encode('greeting-0123456789'); // fixstr header
const BIN_SEED = encode(RNG.bytes(10)); // bin8 header
const DECODE_SEEDS: Uint8Array[] = [...payloads(SEND_SEEDS), STR_SEED, BIN_SEED];

// ── oracle helpers ──────────────────────────────────────────────────────────

/**
 * `@msgpack/msgpack` reports malformed input as `DecodeError` and reports
 * truncated or trailing input as `RangeError` with these messages (observed in
 * CI): both are the library's typed refusals; anything else is untyped.
 */
function isLibraryRefusal(e: unknown): boolean {
  if (e instanceof DecodeError) return true;
  return (
    e instanceof RangeError &&
    /Insufficient data|Extra \d+ of \d+ byte|Offset is outside the bounds of the DataView/.test(e.message)
  );
}

/** 'value' | 'decode-error' | diagnostic naming any other outcome. */
function decodeOutcome(bytes: Uint8Array): string {
  try {
    const v = decode(bytes);
    return v === undefined ? 'UNTYPED:undefined-result' : 'value';
  } catch (e) {
    if (isLibraryRefusal(e)) return 'decode-error';
    return `UNTYPED:${(e as Error).name}: ${(e as Error).message}`;
  }
}

/** Full contract: a decoded value or the module's DecodeError, nothing else. */
function expectSafe(c: MutCase, outcome: string): void {
  expect(
    outcome === 'value' || outcome === 'decode-error',
    diag(c, outcome),
  ).toBe(true);
}

/** BigInt-safe one-line summary for failure diagnostics. */
function brief(v: unknown, depth = 0): string {
  if (depth > 4) return '…';
  if (typeof v === 'bigint') return `${v}n`;
  if (v instanceof Uint8Array) return `bin(${v.length})`;
  if (Array.isArray(v)) return `[${v.slice(0, 4).map((x) => brief(x, depth + 1)).join(',')}]`;
  if (v !== null && typeof v === 'object') {
    return `{${Object.keys(v).slice(0, 8).join(',')}}`;
  }
  return JSON.stringify(v) ?? String(v);
}

/**
 * Rewrite the REAL 4-byte u32 length prefix of a producer frame.
 */
function frameInflationCase(seed: Uint8Array, value: number): MutCase {
  const declared = seed[0] * 0x100_0000 + seed[1] * 0x1_0000 + seed[2] * 0x100 + seed[3];
  const b = seed.slice();
  b[0] = (value >>> 24) & 0xff;
  b[1] = (value >>> 16) & 0xff;
  b[2] = (value >>> 8) & 0xff;
  b[3] = value & 0xff;
  return {
    label: `decl:${declared}->${value === 0xffffffff ? 'u32max' : value}`,
    bytes: b,
    offset: 0,
    byte: b[0],
  };
}

// ── properties ──────────────────────────────────────────────────────────────

describe('framing.decode hostile inputs', () => {
  it('empty and every proper prefix of producer seeds: value or DecodeError', () => {
    DECODE_SEEDS.forEach((s, i) =>
      prefixes(s).forEach((c) =>
        expectSafe({ ...c, label: `seed${i}/${c.label}` }, timed(c, decodeOutcome)),
      ),
    );
  }, 2000);

  it('0x00/0xff/0x7f/0x80 replacement at every offset: value or DecodeError', () => {
    DECODE_SEEDS.forEach((s, i) =>
      replacements(s).forEach((c) =>
        expectSafe({ ...c, label: `seed${i}/${c.label}` }, timed(c, decodeOutcome)),
      ),
    );
  }, 2000);

  it('inflated declared lengths/counts (own max, max+1, u32max): value or DecodeError', () => {
    DECODE_SEEDS.forEach((s, i) =>
      inflations(s).forEach((c) =>
        expectSafe({ ...c, label: `seed${i}/${c.label}` }, timed(c, decodeOutcome)),
      ),
    );
  }, 2000);

  it('200 pseudo-random byte strings: value or DecodeError', () => {
    randomInputs(RNG, 200, 256).forEach((c) => expectSafe(c, timed(c, decodeOutcome)));
  }, 2000);

  it('u32max str/bin/map header from producer seeds refused WITHOUT proportional allocation', () => {
    // Parsed/rewritten from REAL producer headers: the str/bin seeds above
    // start with a str or bin header; the map seeds start with fixmap.
    const cases: MutCase[] = [];
    for (const seed of [STR_SEED, BIN_SEED, DECODE_SEEDS[0]]) {
      for (const c of inflations(seed)) {
        if (c.label.endsWith('u32max')) cases.push(c);
      }
    }
    expect(cases.length).toBeGreaterThanOrEqual(3);
    for (const c of cases) {
      try {
        decode(c.bytes);
        expect.unreachable(diag(c, 'declared u32max accepted'));
      } catch (e) {
        expect(isLibraryRefusal(e), diag(c, `threw an untyped error: ${String(e)}`)).toBe(true);
      }
    }
    const before = process.memoryUsage();
    for (let i = 0; i < 2000; i++) {
      for (const c of cases) {
        try {
          decode(c.bytes);
        } catch {
          /* refused */
        }
      }
    }
    const after = process.memoryUsage();
    const heapGrowth = after.heapUsed - before.heapUsed;
    const abGrowth = after.arrayBuffers - before.arrayBuffers;
    expect(heapGrowth, `heapUsed grew ${heapGrowth} over ${cases.length} u32max cases`)
      .toBeLessThan(8 * 1024 * 1024);
    // heapUsed does not cover ArrayBuffer/Buffer allocations.
    expect(abGrowth, `arrayBuffers grew ${abGrowth} over ${cases.length} u32max cases`)
      .toBeLessThan(8 * 1024 * 1024);
  }, 2000);

  it('accepted producer seeds round-trip as DECODED VALUES', () => {
    for (let i = 0; i < ENCODE_SEEDS.length; i++) {
      const expected = producerValue(new XorShift128(SEED_IDS[i]));
      const got = decode(ENCODE_SEEDS[i]);
      expect(deepEq(got, expected), `seed${i}: got=${brief(got)} expected=${brief(expected)}`).toBe(true);
    }
  }, 2000);

  it('deep nesting (header byte from the producer, repeated) stays value-or-DecodeError', () => {
    // `encode()` refuses nesting beyond 100 levels itself (observed in CI:
    // "Too deep objects in depth 101"), so deeper input is built by repeating
    // the producer's own one-element array header byte.
    const header = encode([0])[0]!;
    const leaf = encode(0)[0]!;
    const levels = 2000;
    const bytes = new Uint8Array(levels + 1);
    bytes.fill(header, 0, levels);
    bytes[levels] = leaf;
    const c: MutCase = { label: `repeated-header-nest-${levels}`, bytes, offset: 0, byte: header };
    expectSafe(c, timed(c, decodeOutcome));
  }, 2000);
});

describe('WsFramer hostile single-message arrivals', () => {
  /**
   * Case-named 2 s deadline for ASYNC cases. The synchronous `timed`
   * helper cannot interrupt a stuck synchronous parser (only the runner or
   * process kill can); this race is the async analogue, not a sync timeout.
   */
  function withDeadline<T>(p: Promise<T>, c: MutCase): Promise<T> {
    let t: ReturnType<typeof setTimeout> | undefined;
    const deadline = new Promise<never>((_, rej) => {
      t = setTimeout(
        () => rej(new Error(`case exceeded 2s deadline: ${diag(c, 'still pending')}`)),
        2000,
      );
      // NOT unref'd: an unref'd timer would not keep the event loop alive,
      // so a stuck await could let the process exit without the deadline
      // ever firing; the timer is cleared on prompt settle below instead.
    });
    // The loser's timer is cleared once the case settles either way, so a
    // prompt completion never leaves a 2s armed rejection behind.
    return Promise.race([p.finally(() => clearTimeout(t)), deadline]);
  }

  /** Per-case memory sampling carried alongside the settled result. */
  interface SampledOutcome {
    res: string;
    /** Snapshot taken immediately after `s.deliver(...)`. */
    after: ReturnType<typeof process.memoryUsage>;
    /** Baseline snapshot taken before the delivery. */
    before: ReturnType<typeof process.memoryUsage>;
  }

  /** Settle one message through a fresh framer; report frame/error + samples. */
  async function outcome(c: MutCase): Promise<SampledOutcome> {
    const before = process.memoryUsage();
    const s = new FakeSocket();
    const framer = new WsFramer(s);
    const p = framer.recv().then(
      (f) => `frame:${hexDump(f)}`,
      (e: Error) => `error:${e.message}`,
    );
    const settled = withDeadline(p, c);
    s.deliver(c.bytes);
    // Snapshot taken IMMEDIATELY after the delivery, before any await, so it
    // reflects this case's allocation rather than a later scheduling point.
    const after = process.memoryUsage();
    return { res: await settled, before, after };
  }

  it('mutated send seeds: frame delivered or module Error, never a crash', () => {
    const pending: Promise<unknown>[] = [];
    for (let i = 0; i < SEND_SEEDS.length; i++) {
      const seed = SEND_SEEDS[i];
      const cases = [...prefixes(seed), ...replacements(seed)];
      for (const c of cases) {
        pending.push(
          outcome(c).then(({ res }) => {
            const ok = res.startsWith('frame:') || res.startsWith('error:frame too short') ||
              res.startsWith('error:length prefix mismatch');
            expect(ok, `seed${i} ${diag(c, res)}`).toBe(true);
          }),
        );
      }
    }
    return Promise.all(pending);
  }, 10000);

  it('over-declared producer frames (declared > actual) are NEVER delivered', () => {
    // Per-case memory sampling: baseline before delivery, snapshot taken
    // immediately after each `s.deliver(...)` and carried out of `outcome`.
    // NOTE: before/after samples cannot prove a transient allocation never
    // occurred between samples; they bound only observed growth.
    const pending: Promise<unknown>[] = [];
    for (let i = 0; i < SEND_SEEDS.length; i++) {
      const seed = SEND_SEEDS[i];
      const declared = seed[0] * 0x100_0000 + seed[1] * 0x1_0000 + seed[2] * 0x100 + seed[3];
      for (const v of [declared + 1, 0xffffffff]) {
        const c = frameInflationCase(seed, v);
        pending.push(
          outcome(c).then(({ res, before, after }) => {
            // NEVER delivered: a 'frame:' result is the defect. Acceptable:
            // a typed refusal or a still-pending deadline rejection; in this
            // implementation the expected outcome is the mismatch rejection.
            expect(res.startsWith('frame:'), `seed${i} ${diag(c, res)}`).toBe(false);
            expect(res, `seed${i} ${diag(c, res)}`).toMatch(
              /^error:(length prefix mismatch|case exceeded 2s deadline)/,
            );
            const heapGrowth = after.heapUsed - before.heapUsed;
            const abGrowth = after.arrayBuffers - before.arrayBuffers;
            expect(heapGrowth, `seed${i} ${diag(c, `heapUsed grew ${heapGrowth}`)}`)
              .toBeLessThan(8 * 1024 * 1024);
            expect(abGrowth, `seed${i} ${diag(c, `arrayBuffers grew ${abGrowth}`)}`)
              .toBeLessThan(1024 * 1024);
          }),
        );
      }
    }
    return Promise.all(pending);
  }, 10000);
});

/** Structural equality (numbers, bigints, strings, bin, arrays, plain maps). */
function deepEq(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (a instanceof Uint8Array && b instanceof Uint8Array) {
    return a.length === b.length && a.every((v, i) => v === b[i]);
  }
  if (Array.isArray(a) && Array.isArray(b)) {
    return a.length === b.length && a.every((v, i) => deepEq(v, b[i]));
  }
  if (a !== null && b !== null && typeof a === 'object' && typeof b === 'object') {
    const ka = Object.keys(a as object).sort();
    const kb = Object.keys(b as object).sort();
    if (ka.length !== kb.length || !ka.every((k, i) => k === kb[i])) return false;
    return ka.every((k) => deepEq((a as Record<string, unknown>)[k], (b as Record<string, unknown>)[k]));
  }
  return false;
}
