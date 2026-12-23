/**
 * Test-only deterministic xorshift128 PRNG and hostile byte mutation
 * helpers for the untrusted-input suites under `__tests__/hostile/`.
 *
 * PRNG seeds are fixed constants. Fuzz byte inputs are NEVER hand-typed:
 * they come from the modules' own producers (framing.encode, WsFramer.send,
 * encodeRecordIdMsgpack) and are then mutated deterministically below.
 */

/** Fixed-seed xorshift128 (Marsaglia) — deterministic across runs. */
export class XorShift128 {
  private x: number;
  private y: number;
  private z: number;
  private w: number;

  constructor(x = 0x9e37_79b9, y = 0x243f_6a88, z = 0xb7e1_5162, w = 0x7f4a_7c15) {
    this.x = x >>> 0;
    this.y = y >>> 0;
    this.z = z >>> 0;
    this.w = w >>> 0;
  }

  /** Next uint32. */
  next(): number {
    const t = (this.x ^ (this.x << 11)) | 0;
    this.x = this.y;
    this.y = this.z;
    this.z = this.w;
    const w = (this.w ^ (this.w >>> 19) ^ t ^ (t >>> 8)) | 0;
    this.w = w;
    return w >>> 0;
  }

  /** Uniform in [0, n). Requires n > 0. */
  below(n: number): number {
    return this.next() % n;
  }

  /** One pseudo-random byte. */
  byte(): number {
    return this.next() >>> 24;
  }

  /** `n` pseudo-random bytes. */
  bytes(n: number): Uint8Array {
    const out = new Uint8Array(n);
    for (let i = 0; i < n; i++) out[i] = this.byte();
    return out;
  }
}

/** First `max` (default 128) bytes as hex, for failure diagnostics. */
export function hexDump(bytes: Uint8Array, max = 128): string {
  const n = Math.min(bytes.length, max);
  let s = '';
  for (let i = 0; i < n; i++) s += bytes[i].toString(16).padStart(2, '0');
  return s + (bytes.length > n ? '…' : '');
}

/** Shared failure diagnostic: case, offset, the case's byte, input hex. */
export function diag(c: MutCase, outcome: string): string {
  return `case ${c.label} offset=${c.offset} byte=0x${c.byte.toString(16)} ` +
    `len=${c.bytes.length} input=${hexDump(c.bytes)} → ${outcome}`;
}

/**
 * Measure one synchronous case. The enclosing 2 s Vitest timeout is the
 * only real interrupt for a non-returning synchronous parser; this timing
 * check is NOT a preemptive per-case timeout.
 */
export function timed(c: MutCase, f: (bytes: Uint8Array) => string): string {
  const t0 = Date.now();
  let outcome: string;
  try {
    outcome = f(c.bytes);
  } catch (e) {
    const err = e as Error;
    throw new Error(diag(c, `threw ${err.name}: ${err.message}`), { cause: e });
  }
  const ms = Date.now() - t0;
  if (ms > 2000) throw new Error(`case exceeded 2s: ${diag(c, `${outcome} took ${ms}ms`)}`);
  return outcome;
}

/** One mutated input with its diagnostics. */
export interface MutCase {
  label: string;
  bytes: Uint8Array;
  offset: number;
  byte: number;
}

/** The empty prefix and every proper prefix. */
export function prefixes(seed: Uint8Array): MutCase[] {
  const out: MutCase[] = [
    // byte = the first omitted seed byte (0 if the seed itself is empty).
    { label: 'prefix:empty', bytes: new Uint8Array(0), offset: 0, byte: seed[0] ?? 0 },
  ];
  for (let k = 1; k < seed.length; k++) {
    out.push({ label: `prefix:${k}`, bytes: seed.subarray(0, k), offset: k, byte: seed[k] });
  }
  return out;
}

const REPLACEMENTS = [0x00, 0xff, 0x7f, 0x80];

/** Single-byte replacement by 0x00/0xff/0x7f/0x80 at every offset. */
export function replacements(seed: Uint8Array): MutCase[] {
  const out: MutCase[] = [];
  for (let i = 0; i < seed.length; i++) {
    for (const b of REPLACEMENTS) {
      if (seed[i] === b) continue;
      const bytes = seed.slice();
      bytes[i] = b;
      out.push({ label: `repl@${i}=0x${b.toString(16)}`, bytes, offset: i, byte: b });
    }
  }
  return out;
}

function be32(v: number): Uint8Array {
  return new Uint8Array([(v >>> 24) & 0xff, (v >>> 16) & 0xff, (v >>> 8) & 0xff, v & 0xff]);
}

/**
 * Parse the REAL first msgpack header of `seed` and rewrite its declared
 * length/count, dropping the prior length field. For each family: the
 * header's OWN format maximum, one above the declared value, and 0xffffffff
 * (which is itself the maximum of the 32-bit forms). Non-length headers
 * yield no cases.
 */
export function inflations(seed: Uint8Array): MutCase[] {
  if (seed.length === 0) return [];
  const m = seed[0];
  const rest = seed.subarray(1);
  const out: MutCase[] = [];
  const add = (label: string, bytes: Uint8Array, byte: number): void => {
    out.push({ label: `inflate:${label}`, bytes, offset: 0, byte });
  };
  const push32 = (marker: number, len: number, drop: number, label: string): void => {
    const b = new Uint8Array(5 + rest.length - drop);
    b[0] = marker;
    b.set(be32(len), 1);
    b.set(rest.subarray(drop), 5);
    add(label, b, marker);
  };
  const parse16 = (): number => ((seed[1] << 8) | seed[2]) >>> 0;
  const parse32 = (): number =>
    (((seed[1] << 24) | (seed[2] << 16) | (seed[3] << 8) | seed[4]) >>> 0);
  if (m >= 0x80 && m <= 0x8f) {
    const n = m & 0x0f;
    if (n < 15) {
      const b = new Uint8Array([0x8f, ...rest]);
      add(`fixmap ${n}->fixmap-max(15)`, b, 0x8f);
    }
    push32(0xdf, n + 1, 0, `fixmap ${n}->map32 ${n + 1}`);
    push32(0xdf, 0xffffffff, 0, `fixmap ${n}->map32 u32max`);
  } else if (m >= 0x90 && m <= 0x9f) {
    const n = m & 0x0f;
    if (n < 15) {
      const b = new Uint8Array([0x9f, ...rest]);
      add(`fixarr ${n}->fixarr-max(15)`, b, 0x9f);
    }
    push32(0xdd, n + 1, 0, `fixarr ${n}->arr32 ${n + 1}`);
    push32(0xdd, 0xffffffff, 0, `fixarr ${n}->arr32 u32max`);
  } else if (m >= 0xa0 && m <= 0xbf) {
    const n = m & 0x1f;
    if (n < 31) {
      const b = new Uint8Array([0xbf, ...rest]);
      add(`fixstr ${n}->fixstr-max(31)`, b, 0xbf);
    }
    push32(0xdb, n + 1, 0, `fixstr ${n}->str32 ${n + 1}`);
    push32(0xdb, 0xffffffff, 0, `fixstr ${n}->str32 u32max`);
  } else if (m === 0xc4) {
    const n = seed[1];
    if (n < 255) {
      const b = new Uint8Array(2 + (rest.length - 1));
      b[0] = 0xc4;
      b[1] = 0xff;
      b.set(rest.subarray(1), 2);
      add(`bin8 ${n}->bin8-max(255)`, b, 0xff);
    }
    push32(0xc6, n + 1, 1, `bin8 ${n}->bin32 ${n + 1}`);
    push32(0xc6, 0xffffffff, 1, `bin8 ${n}->bin32 u32max`);
  } else if (m === 0xdc || m === 0xde) {
    const n = parse16();
    const label = m === 0xdc ? 'arr16' : 'map16';
    const b = new Uint8Array(3 + (rest.length - 2));
    b[0] = m;
    b[1] = 0xff;
    b[2] = 0xff;
    b.set(rest.subarray(2), 3);
    add(`${label} ${n}->16bit-max(65535)`, b, 0xff);
    push32(m + 1, n + 1, 2, `${label} ${n}->32bit ${n + 1}`);
    push32(m + 1, 0xffffffff, 2, `${label} ${n}->32bit u32max`);
  } else if (m === 0xda || m === 0xc5) {
    const n = parse16();
    const label = m === 0xda ? 'str16' : 'bin16';
    const b = new Uint8Array(3 + (rest.length - 2));
    b[0] = m;
    b[1] = 0xff;
    b[2] = 0xff;
    b.set(rest.subarray(2), 3);
    add(`${label} ${n}->16bit-max(65535)`, b, 0xff);
    push32(m + 1, n + 1, 2, `${label} ${n}->32bit ${n + 1}`);
    push32(m + 1, 0xffffffff, 2, `${label} ${n}->32bit u32max`);
  } else if (m === 0xdd || m === 0xdf || m === 0xdb || m === 0xc6) {
    const n = parse32();
    const label = m === 0xdd ? 'arr32' : m === 0xdf ? 'map32' : m === 0xdb ? 'str32' : 'bin32';
    push32(m, 0xffffffff, 4, `${label} ${n}->u32max`);
    push32(m, n + 1, 4, `${label} ${n}->${n + 1}`);
  }
  return out;
}

/** `n` pseudo-random byte strings, lengths 1..maxLen. */
export function randomInputs(rng: XorShift128, n: number, maxLen: number): MutCase[] {
  const out: MutCase[] = [];
  for (let i = 0; i < n; i++) {
    const bytes = rng.bytes(1 + rng.below(maxLen));
    out.push({ label: `rand:${i}`, bytes, offset: 0, byte: bytes[0] });
  }
  return out;
}
