/**
 * Shared fuzz harness: fixed-seed xorshift PRNG, producer-based seeds,
 * mutations (byte, prefix, header length incl. the real transport ceiling,
 * msgpack header count), and the typed-outcome oracle. Test-only.
 */

import { DecodeError } from '@msgpack/msgpack';

import { MAX_FRAME_SIZE_DEFAULT } from '../../../../core/protocol/framing.js';

// Mirrors the sibling lane's library refusal predicate (task fuzz-tsproto-2148,
// intentionally not imported so each harness owns its copy): @msgpack/msgpack
// surfaces truncated/oversized input as its own DecodeError or a raw RangeError
// from the DataView reader. Those are typed library refusals, not untyped leaks.
export function isLibraryRefusal(e: unknown): boolean {
  if (e instanceof DecodeError) return true;
  return e instanceof RangeError && /Insufficient data|Extra \d+ of \d+ byte|Offset is outside the bounds of the DataView/.test(e.message);
}

export const FRAME_CEILING = MAX_FRAME_SIZE_DEFAULT;

/** Fixed-seed xorshift32, stepped per byte. */
export function xorshift32(seed: number): () => number {
  let s = seed >>> 0 || 0x9e3779b9;
  return () => {
    s ^= s << 13;
    s ^= s >>> 17;
    s ^= s << 5;
    return (s >>> 0) % 256;
  };
}

export function prngBytes(n: number, next: () => number): Uint8Array {
  const out = new Uint8Array(n);
  for (let i = 0; i < n; i++) out[i] = next();
  return out;
}

export function hex(bytes: Uint8Array, max = 128): string {
  const n = Math.min(bytes.length, max);
  let s = '';
  for (let i = 0; i < n; i++) s += bytes[i].toString(16).padStart(2, '0');
  return bytes.length > max ? `${s}...(${bytes.length}B)` : s;
}

/** Parse the real `[u32_be length]` header of a transport frame. */
export function declaredLength(bytes: Uint8Array): number {
  return ((bytes[0] << 24) | (bytes[1] << 16) | (bytes[2] << 8) | bytes[3]) >>> 0;
}

export function rewriteLength(bytes: Uint8Array, value: number): Uint8Array {
  const out = bytes.slice();
  out[0] = (value >>> 24) & 0xff;
  out[1] = (value >>> 16) & 0xff;
  out[2] = (value >>> 8) & 0xff;
  out[3] = value & 0xff;
  return out;
}

/** Wire form produced by `WsFramer.send`: `[u32_be length][payload]`. */
export function frame(payload: Uint8Array): Uint8Array {
  const len = payload.length >>> 0;
  const out = new Uint8Array(4 + payload.length);
  out[0] = (len >>> 24) & 0xff;
  out[1] = (len >>> 16) & 0xff;
  out[2] = (len >>> 8) & 0xff;
  out[3] = len & 0xff;
  out.set(payload, 4);
  return out;
}

export interface Mutant {
  name: string;
  bytes: Uint8Array;
  /** Offset of the changed byte, for failure diagnostics. */
  offset?: number;
  /** New byte at `offset`, for failure diagnostics. */
  byte?: number;
}

/** Byte-exact equality; used to filter byte-identical mutation inputs. */
export function bytesEqual(a: Uint8Array, b: Uint8Array): boolean {
  return a.length === b.length && a.every((v, i) => v === b[i]);
}

/** Single-byte replacement by 0x00/0xff/0x7f/0x80 at every offset (stride 512+).
 *  Byte-identical no-op replacements (seed[i] already equals the stamp) are
 *  excluded before dispatch, and never counted as accepted differing mutants. */
export function byteMutants(seed: Uint8Array): Mutant[] {
  const stride = seed.length > 512 ? Math.ceil(seed.length / 512) : 1;
  const stamps = [0x00, 0xff, 0x7f, 0x80];
  const out: Mutant[] = [];
  for (let i = 0; i < seed.length; i += stride) {
    for (const b of stamps) {
      if (seed[i] === b) continue;
      const m = seed.slice();
      m[i] = b;
      out.push({ name: `byte@${i}=0x${b.toString(16)}`, bytes: m, offset: i, byte: b });
    }
  }
  return out;
}

/** Empty prefix + every proper prefix. */
export function prefixMutants(seed: Uint8Array): Mutant[] {
  const out: Mutant[] = [{ name: 'prefix@0', bytes: new Uint8Array(0), offset: 0 }];
  for (let i = 1; i < seed.length; i++) {
    out.push({ name: `prefix@${i}`, bytes: seed.slice(0, i), offset: i });
  }
  return out;
}

/**
 * Inflate the parsed real transport header: one above the held bytes, the
 * real 16 MiB ceiling, and 0xffffffff (never 0xfffffffe). Byte-identical
 * rewrites are filtered out.
 */
export function lengthMutants(seed: Uint8Array): Mutant[] | null {
  if (seed.length < 4) return null;
  const declared = declaredLength(seed);
  const mk = (value: number): Mutant => ({
    name: `len@0-3=0x${value.toString(16).padStart(8, '0')}`,
    bytes: rewriteLength(seed, value),
    offset: 3,
    byte: value & 0xff,
  });
  return [mk((declared + 1) >>> 0), mk(FRAME_CEILING), mk(0xffffffff)].filter(
    (m) => !bytesEqual(m.bytes, seed),
  );
}

export interface CountHeader {
  marker: number;
  width: 0 | 2 | 4;
  kind: 'map' | 'array';
  count: number;
}

/**
 * Parse the real top-level msgpack array/map marker and count across ALL
 * container widths: fixmap (0x80-0x8f), fixarray (0x90-0x9f), map16 (0xde),
 * array16 (0xdc), map32 (0xdf), array32 (0xdd).
 */
export function parseCountHeader(seed: Uint8Array): CountHeader | null {
  const b = seed[0];
  if (b === undefined) return null;
  if (b >= 0x80 && b <= 0x8f) return { marker: b, width: 0, kind: 'map', count: b & 0x0f };
  if (b >= 0x90 && b <= 0x9f) return { marker: b, width: 0, kind: 'array', count: b & 0x0f };
  if (b === 0xde || b === 0xdc) {
    return {
      marker: b,
      width: 2,
      kind: b === 0xde ? 'map' : 'array',
      count: (((seed[1] ?? 0) & 0xff) << 8) | ((seed[2] ?? 0) & 0xff),
    };
  }
  if (b === 0xdf || b === 0xdd) {
    return {
      marker: b,
      width: 4,
      kind: b === 0xdf ? 'map' : 'array',
      count:
        ((((seed[1] ?? 0) & 0xff) << 24) |
          (((seed[2] ?? 0) & 0xff) << 16) |
          (((seed[3] ?? 0) & 0xff) << 8) |
          ((seed[4] ?? 0) & 0xff)) >>>
        0,
    };
  }
  return null;
}

/**
 * Rewrite the parsed top-level msgpack count, preserving the body verbatim:
 * - fixed header: fixed max 15 in place (16-bit widened when the seed
 *   already holds 15, so the max case is never a byte-identical no-op),
 *   parsed count+1 widened to map16/array16, 0xffffffff widened to
 *   map32/array32. The width-0 encoder writes the marker as the ORIGINAL
 *   high nibble plus the requested count low nibble, so a width-0 rewrite
 *   is a real byte change whenever the count differs;
 * - 16-bit: in-place 0xffff max, in-place parsed count+1 (widened to 32-bit
 *   only when it no longer fits), and 0xffffffff widened to 32-bit;
 * - 32-bit: actual width preserved, parsed count+1 and 0xffffffff.
 * `count+1` always derives from the PARSED count, never from the byte
 * length. A map body holds 2 encoded values per entry, so any per-entry
 * arithmetic must be `2 * count` — this rewrite never guesses from byte
 * length because the body is copied verbatim. Byte-identical rewrites are
 * filtered out.
 */
export function countMutants(seed: Uint8Array): Mutant[] {
  const h = parseCountHeader(seed);
  if (!h) return [];
  const headerLen = h.width === 0 ? 1 : h.width === 2 ? 3 : 5;
  const body = seed.slice(headerLen);
  const u16 = h.kind === 'map' ? 0xde : 0xdc;
  const u32 = h.kind === 'map' ? 0xdf : 0xdd;
  const enc = (marker: number, width: 0 | 2 | 4, count: number): Uint8Array => {
    // Width 0: fixmap/fixarray carry the count in the marker's LOW NIBBLE, so
    // the rewritten marker is the original high nibble plus the count nibble
    // — a real byte change whenever the requested count differs.
    const head =
      width === 0
        ? Uint8Array.of((marker & 0xf0) | (count & 0x0f))
        : width === 2
          ? Uint8Array.of(marker, (count >>> 8) & 0xff, count & 0xff)
          : Uint8Array.of(marker, (count >>> 24) & 0xff, (count >>> 16) & 0xff, (count >>> 8) & 0xff, count & 0xff);
    const out = new Uint8Array(head.length + body.length);
    out.set(head, 0);
    out.set(body, head.length);
    return out;
  };
  const plusOne = h.count + 1;
  const out: Mutant[] = [];
  if (h.width === 0) {
    if (h.count < 0x0f) {
      const fixedMax = (h.marker & 0xf0) | 0x0f;
      out.push({
        name: `count@0=0x${fixedMax.toString(16)}(fixed max 15)`,
        bytes: enc(h.marker, 0, 0x0f),
        offset: 0,
        byte: fixedMax,
      });
    } else {
      // The seed already holds the fixed max 15: the in-place rewrite would
      // be a byte-identical no-op, so widen the max-count case to 16-bit
      // instead — the corpus keeps a real representable max-count mutation.
      out.push({
        name: 'count@0-2=15(u16 widened, seed already at fixed max 15)',
        bytes: enc(u16, 2, 0x0f),
        offset: 2,
        byte: 0x0f,
      });
    }
    out.push({
      name: `count@0-2=${plusOne}(u16 widened, parsed count+1)`,
      bytes: enc(u16, 2, plusOne),
      offset: 2,
      byte: plusOne & 0xff,
    });
    out.push({
      name: 'count@0-4=0xffffffff(u32 widened)',
      bytes: enc(u32, 4, 0xffffffff),
      offset: 4,
      byte: 0xff,
    });
  } else if (h.width === 2) {
    out.push({ name: 'count@1-2=0xffff', bytes: enc(h.marker, 2, 0xffff), offset: 2, byte: 0xff });
    if (plusOne <= 0xffff) {
      out.push({
        name: `count@1-2=${plusOne}(parsed count+1)`,
        bytes: enc(h.marker, 2, plusOne),
        offset: 2,
        byte: plusOne & 0xff,
      });
    } else {
      out.push({
        name: `count@1-4=${plusOne}(u32 widened, parsed count+1)`,
        bytes: enc(u32, 4, plusOne),
        offset: 4,
        byte: plusOne & 0xff,
      });
    }
    out.push({
      name: 'count@1-4=0xffffffff(u32 widened)',
      bytes: enc(u32, 4, 0xffffffff),
      offset: 4,
      byte: 0xff,
    });
  } else {
    if (h.count < 0xffffffff) {
      out.push({
        name: `count@1-4=${plusOne}(parsed count+1)`,
        bytes: enc(h.marker, 4, plusOne),
        offset: 4,
        byte: plusOne & 0xff,
      });
    }
    out.push({ name: 'count@1-4=0xffffffff', bytes: enc(h.marker, 4, 0xffffffff), offset: 4, byte: 0xff });
  }
  return out.filter((m) => !bytesEqual(m.bytes, seed));
}

/**
 * Suite-level count-corpus oracle: the corpus holds exactly the requested
 * number of representable cases and EVERY mutant is a real byte change — a
 * byte-identical no-op must never be dispatched as a "mutation".
 */
export function assertCountCorpus(seed: Uint8Array, mutants: Mutant[], requested: number): void {
  if (mutants.length !== requested) {
    throw new Error(
      `FAIL count corpus: requested ${requested} representable cases, produced ${mutants.length}`,
    );
  }
  for (const m of mutants) {
    if (bytesEqual(m.bytes, seed)) {
      throw new Error(`FAIL count corpus: ${m.name} is a byte-identical no-op against the seed`);
    }
  }
}

/** N pseudo-random byte strings (same shape as the seed). */
export function randomMutants(seed: Uint8Array, count: number, seedNum: number): Mutant[] {
  const next = xorshift32(seedNum);
  const out: Mutant[] = [];
  for (let i = 0; i < count; i++) {
    const m = new Uint8Array(seed.length);
    for (let j = 0; j < m.length; j++) m[j] = next();
    out.push({ name: `rand#${i}`, bytes: m, offset: 0 });
  }
  return out;
}

/** Every split point delivered as two arrivals (TCP chunk stream semantics). */
export function splits(seed: Uint8Array): Mutant[] {
  const out: Mutant[] = [];
  for (let i = 0; i <= seed.length; i++) {
    out.push({ name: `split@${i}`, bytes: seed.slice(0, i), offset: i });
  }
  return out;
}

export type Outcome =
  | { kind: 'resolved'; value: unknown }
  | { kind: 'rejected'; error: unknown }
  | { kind: 'hang' };

/**
 * Race a promise against a per-case deadline. On timeout this throws a
 * labeled failure carrying the case name; callers that must observe the
 * `hang` kind should drive their own shorter deadline instead.
 */
export async function outcome(
  run: () => Promise<unknown>,
  label: string,
  ms = 2000,
  seedBytes?: Uint8Array,
  offset?: number,
  byte?: number,
): Promise<Outcome> {
  const timer = new Promise<'hang'>((resolve) => {
    const t = setTimeout(() => resolve('hang'), ms);
    (t as { unref?: () => void }).unref?.();
  });
  const r = await Promise.race([
    run().then(
      (value) => ({ kind: 'resolved', value }) as Outcome,
      (error) => ({ kind: 'rejected', error }) as Outcome,
    ),
    timer,
  ]);
  if (r === 'hang') {
    throw new Error(
      `HANG ${label}` +
        (offset !== undefined ? ` offset=${offset}` : '') +
        (byte !== undefined ? ` byte=0x${byte.toString(16)}` : '') +
        ` after ${ms}ms` +
        (seedBytes ? ` input=${hex(seedBytes)}` : ''),
    );
  }
  return r;
}

/** The module's typed outcome: an Error, never RangeError/TypeError. */
export function assertTyped(
  label: string,
  seedBytes: Uint8Array,
  error: unknown,
  offset?: number,
  byte?: number,
): void {
  const where =
    (offset !== undefined ? ` offset=${offset}` : '') +
    (byte !== undefined ? ` byte=0x${byte.toString(16)}` : '');
  if (!(error instanceof Error)) {
    throw new Error(`FAIL ${label}${where} input=${hex(seedBytes)}: non-Error outcome ${String(error)}`);
  }
  if (isLibraryRefusal(error)) return;
  if (error instanceof RangeError || error instanceof TypeError) {
    throw new Error(
      `FAIL ${label}${where} input=${hex(seedBytes)}: untyped ${error.constructor.name}: ${error.message}`,
    );
  }
}

/** An accepted mutation must decode differently and survive re-encode. */
export function stableRoundtrip(
  decode: (b: Uint8Array) => unknown,
  encode: (v: unknown) => Uint8Array,
  value: unknown,
): boolean {
  try {
    const again = decode(encode(value));
    return JSON.stringify(again) === JSON.stringify(value);
  } catch {
    return false;
  }
}

export function failCase(
  label: string,
  seedBytes: Uint8Array,
  why: string,
  offset?: number,
  byte?: number,
): never {
  throw new Error(
    `FAIL ${label}` +
      (offset !== undefined ? ` offset=${offset}` : '') +
      (byte !== undefined ? ` byte=0x${byte.toString(16)}` : '') +
      ` input=${hex(seedBytes)}: ${why}`,
  );
}

/**
 * Run per-case assertions and augment ANY failure (including vitest expect
 * failures and accepted-mutation checks) with case name, changed offset and
 * byte, and <=128-byte input hex. Prefix cases pass `byte === undefined`.
 */
export function withDiagnostics<T>(
  label: string,
  seedBytes: Uint8Array,
  offset: number | undefined,
  byte: number | undefined,
  run: () => T,
): T {
  try {
    return run();
  } catch (e) {
    const where =
      (offset !== undefined ? ` offset=${offset}` : '') +
      (byte !== undefined ? ` byte=0x${byte.toString(16)}` : '');
    throw new Error(`${String(e)} [case=${label}${where} input=${hex(seedBytes)}]`);
  }
}
