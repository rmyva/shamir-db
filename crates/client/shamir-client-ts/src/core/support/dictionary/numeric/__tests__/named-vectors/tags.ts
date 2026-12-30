/** Lossless JSON tags used by the named-value vectors. */

import { expression } from '../../../../../builders/read/expression.js';

const EXPRESSION = Symbol.for('@shamir/client.expression');
const DECIMAL = Symbol.for('@shamir/named-vectors.decimal');
const I64_MIN = -(1n << 63n);
const I64_MAX = (1n << 63n) - 1n;
const U64_MAX = (1n << 64n) - 1n;

/** A lossless decimal marker for values with no native JavaScript decimal type. */
export function decimal(value: string): unknown {
  const marker: Record<PropertyKey, unknown> = {};
  Object.defineProperty(marker, DECIMAL, { value, enumerable: false });
  return Object.freeze(marker);
}

function decimalText(value: object): string | undefined {
  return Object.hasOwn(value, DECIMAL) ? (value as Record<PropertyKey, string>)[DECIMAL] : undefined;
}

function base64url(bytes: Uint8Array): string {
  const alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_';
  let out = '';
  for (let i = 0; i < bytes.length; i += 3) {
    const a = bytes[i] as number;
    const hasB = i + 1 < bytes.length;
    const hasC = i + 2 < bytes.length;
    const b = hasB ? (bytes[i + 1] as number) : 0;
    const c = hasC ? (bytes[i + 2] as number) : 0;
    out += alphabet[a >> 2];
    out += alphabet[((a & 3) << 4) | (b >> 4)];
    if (hasB) out += alphabet[((b & 15) << 2) | (c >> 6)];
    if (hasC) out += alphabet[c & 63];
  }
  return out;
}

function fromBase64url(text: string): Uint8Array {
  if (!/^[A-Za-z0-9_-]*$/.test(text) || text.length % 4 === 1) {
    throw new TypeError('invalid unpadded base64url binary tag');
  }
  const alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_';
  const bytes: number[] = [];
  let accumulator = 0;
  let bits = 0;
  for (const character of text) {
    const value = alphabet.indexOf(character);
    if (value < 0) throw new TypeError('invalid unpadded base64url binary tag');
    accumulator = (accumulator << 6) | value;
    bits += 6;
    if (bits >= 8) {
      bits -= 8;
      bytes.push((accumulator >> bits) & 0xff);
    }
  }
  if (bits > 0 && (accumulator & ((1 << bits) - 1)) !== 0) {
    throw new TypeError('non-canonical unpadded base64url binary tag');
  }
  return Uint8Array.from(bytes);
}

function put(target: Record<string, unknown>, key: string, value: unknown): void {
  Object.defineProperty(target, key, { value, enumerable: true, configurable: true, writable: true });
}

function mapEntries(value: Record<string, unknown>, tagged: boolean): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const [key, child] of Object.entries(value)) {
    if (child === undefined || typeof child === 'function') continue;
    put(out, key, tagged ? tag(child) : untag(child));
  }
  return out;
}

function oneTag(value: Record<string, unknown>, key: string): { readonly found: boolean; readonly value?: unknown } {
  const keys = Object.keys(value);
  return keys.length === 1 && keys[0] === key ? { found: true, value: value[key] } : { found: false };
}

/** Convert JavaScript values to the reversible JSON representation. */
export function tag(x: unknown): unknown {
  if (typeof x === 'bigint') {
    if (x >= I64_MIN && x <= I64_MAX) return { $i64: x.toString() };
    if (x >= 0n && x <= U64_MAX) return { $u64: x.toString() };
    return { $big: x.toString() };
  }
  if (typeof x === 'number') {
    if (Number.isNaN(x)) return { $f64: 'NaN' };
    if (x === Infinity) return { $f64: 'Infinity' };
    if (x === -Infinity) return { $f64: '-Infinity' };
    if (Object.is(x, -0)) return { $f64: '-0' };
    if (Number.isInteger(x) && !Number.isSafeInteger(x)) return { $f64: x.toString() };
    return x;
  }
  if (x === null || typeof x === 'string' || typeof x === 'boolean') return x;
  if (x instanceof Uint8Array) return { $bin: base64url(x) };
  if (Array.isArray(x)) return x.map(tag);
  if (typeof x !== 'object') throw new TypeError(`unsupported value type: ${typeof x}`);

  const dec = decimalText(x);
  if (dec !== undefined) return { $dec: dec };
  if (Object.hasOwn(x, EXPRESSION)) return mapEntries(x as Record<string, unknown>, true);
  if (x instanceof Set) return { $set: [...x].map(tag) };
  if (Object.getPrototypeOf(x) !== Object.prototype && Object.getPrototypeOf(x) !== null) {
    throw new TypeError('only plain records, sets, binary values, and marked expressions are supported');
  }

  const record = x as Record<string, unknown>;
  const keys = Object.keys(record);
  if (keys.length === 1 && keys[0]?.startsWith('$')) return { $map: mapEntries(record, true) };
  return mapEntries(record, true);
}

function requiredString(value: unknown, tagName: string): string {
  if (typeof value !== 'string') throw new TypeError(`${tagName} tag requires a string`);
  return value;
}

function taggedMapPayload(value: unknown, tagName: string): Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value) || value instanceof Uint8Array) {
    throw new TypeError(`${tagName} tag requires a record`);
  }
  return value as Record<string, unknown>;
}

/** Decode the tagged representation. For supported inputs, untag(tag(x)) equals x. */
export function untag(x: unknown): unknown {
  if (x === null || typeof x !== 'object') return x;
  if (Array.isArray(x)) return x.map(untag);
  if (x instanceof Uint8Array) return new Uint8Array(x);

  const value = x as Record<string, unknown>;
  const i64 = oneTag(value, '$i64');
  if (i64.found) {
    const text = requiredString(i64.value, '$i64');
    if (!/^-?(?:0|[1-9]\d*)$/.test(text)) throw new TypeError('invalid $i64 decimal string');
    const parsed = BigInt(text);
    if (parsed < I64_MIN || parsed > I64_MAX) throw new RangeError('$i64 value is out of range');
    return parsed;
  }
  const u64 = oneTag(value, '$u64');
  if (u64.found) {
    const text = requiredString(u64.value, '$u64');
    if (!/^(?:0|[1-9]\d*)$/.test(text)) throw new TypeError('invalid $u64 decimal string');
    const parsed = BigInt(text);
    if (parsed > U64_MAX) throw new RangeError('$u64 value is out of range');
    return parsed;
  }
  const big = oneTag(value, '$big');
  if (big.found) {
    const text = requiredString(big.value, '$big');
    if (!/^-?(?:0|[1-9]\d*)$/.test(text)) throw new TypeError('invalid $big decimal string');
    return BigInt(text);
  }
  const dec = oneTag(value, '$dec');
  if (dec.found) return decimal(requiredString(dec.value, '$dec'));
  const bin = oneTag(value, '$bin');
  if (bin.found) return fromBase64url(requiredString(bin.value, '$bin'));
  const set = oneTag(value, '$set');
  if (set.found) {
    if (!Array.isArray(set.value)) throw new TypeError('$set tag requires an array');
    return new Set(set.value.map(untag));
  }
  const f64 = oneTag(value, '$f64');
  if (f64.found) {
    const text = requiredString(f64.value, '$f64');
    if (text === 'NaN') return NaN;
    if (text === 'Infinity') return Infinity;
    if (text === '-Infinity') return -Infinity;
    if (text === '-0') return -0;
    const parsed = Number(text);
    if (!Number.isFinite(parsed) || !Number.isInteger(parsed) || parsed.toString() !== text) {
      throw new TypeError('invalid integral-float $f64 tag');
    }
    return parsed;
  }
  const map = oneTag(value, '$map');
  if (map.found) return mapEntries(taggedMapPayload(map.value, '$map'), false);
  if (Object.hasOwn(value, '$query')) return expression(mapEntries(value, false));
  if (['$fn', '$expr', '$ref', '$cond', '$event', '$param', '$switch'].some(key => oneTag(value, key).found)) {
    return expression(mapEntries(value, false));
  }

  if (Object.getPrototypeOf(value) !== Object.prototype && Object.getPrototypeOf(value) !== null) {
    throw new TypeError('tagged JSON objects must be plain records');
  }
  return mapEntries(value, false);
}

export const tagExamples: readonly unknown[] = Object.freeze([
  null,
  true,
  'named-vector',
  0,
  Number.MAX_SAFE_INTEGER,
  1.25,
  2 ** 53,
  NaN,
  Infinity,
  -Infinity,
  -0,
  -(1n << 63n),
  (1n << 63n) - 1n,
  (1n << 53n) + 1n,
  (1n << 64n) - 1n,
  1n << 64n,
  decimal('12345678901234567890.00100'),
  new Uint8Array([0, 1, 127, 128, 255]),
  new Set([1, 'one', 2n]),
  [null, { nested: true }],
  { '$fn': 'user data' },
  { '$i64': 'not-a-tagged-integer' },
  expression({ $fn: 'NOW' }),
]);
