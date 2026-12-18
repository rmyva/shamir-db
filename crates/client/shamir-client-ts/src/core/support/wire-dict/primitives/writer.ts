/**
 * Strict MessagePack writer for the numeric wire-dictionary form.
 *
 * Byte-level accumulator — no `Buffer`, no `@msgpack/msgpack` — appending to
 * internal chunks and producing one `Uint8Array` from `finish()`. All integers
 * are written big-endian with the SHORTEST canonical marker, exactly as the
 * Rust `rmp` serializer writes them:
 *
 *   unsigned  0..127 positive fixint, then uint8, uint16, uint32, uint64
 *   signed    non-negative via the unsigned rules; negative fixint to -32,
 *             then int8, int16, int32, int64
 *   str       fixstr <= 31 bytes, then str8, str16, str32
 *   bin       bin8, bin16, bin32 (no fixbin exists)
 *   map/array fixmap/fixarray <= 15, then *16, then *32
 *   ext       fixext 1/2/4/8/16 for those exact payload sizes, else ext8/16/32
 *
 * Out-of-range or non-finite input throws a `RangeError` with a clear message;
 * it is never wrapped and never silently truncated.
 */

import type { WireExt, WireF32, WireF64, WireKey, WireMap, WireValue } from './reader.js';

const MAX_SAFE = Number.MAX_SAFE_INTEGER;
const U8_MAX = 0xff;
const U16_MAX = 0xffff;
const U32_MAX = 0xffff_ffff;
const U64_MAX = 0xffff_ffff_ffff_ffffn;
const I64_MIN = -0x8000_0000_0000_0000n;
const I64_MAX = 0x7fff_ffff_ffff_ffffn;

const NIL = 0xc0;
const FALSE = 0xc2;
const TRUE = 0xc3;
const BIN8 = 0xc4;
const BIN16 = 0xc5;
const BIN32 = 0xc6;
const EXT8 = 0xc7;
const EXT16 = 0xc8;
const EXT32 = 0xc9;
const FLOAT32 = 0xca;
const FLOAT64 = 0xcb;
const UINT8 = 0xcc;
const UINT16 = 0xcd;
const UINT32 = 0xce;
const UINT64 = 0xcf;
const INT8 = 0xd0;
const INT16 = 0xd1;
const INT32 = 0xd2;
const INT64 = 0xd3;
const FIXEXT1 = 0xd4;
const STR8 = 0xd9;
const STR16 = 0xda;
const STR32 = 0xdb;
const ARRAY16 = 0xdc;
const ARRAY32 = 0xdd;
const MAP16 = 0xde;
const MAP32 = 0xdf;

/** Canonical fixext payload sizes, in marker order FIXEXT1..FIXEXT16. */
const FIXEXT_SIZES: readonly number[] = [1, 2, 4, 8, 16];

const encoder = new TextEncoder();

/** Narrowing helpers for the generic reader value tree. */
function isWireF32(value: object): value is WireF32 {
  return 'f32' in value;
}

function isWireF64(value: object): value is WireF64 {
  return 'f64' in value;
}

function isWireExt(value: object): value is WireExt {
  return 'extType' in value;
}

function isWireMap(value: object): value is WireMap {
  // Arrays inherit `entries` from `Array.prototype`: require an own array.
  return 'entries' in value && Array.isArray((value as WireMap).entries);
}

function rangeError(message: string): never {
  throw new RangeError(message);
}

/** Range-validate an integer given as `number` or `bigint` against [min, max]. */
function validateInteger(value: number | bigint, min: bigint, max: bigint, label: string): bigint {
  if (typeof value === 'number') {
    if (!Number.isFinite(value)) {
      rangeError(`${label} must be a finite integer, got ${value}`);
    }
    if (!Number.isInteger(value)) {
      rangeError(`${label} must be an integer, got ${value}`);
    }
    if (value > MAX_SAFE || value < Number.MIN_SAFE_INTEGER) {
      rangeError(
        `${label} beyond the safe-integer range must be passed as bigint, got ${value}`,
      );
    }
    const asBigint = BigInt(value);
    if (asBigint < min || asBigint > max) {
      rangeError(`${label} out of range [${min}, ${max}]: ${value}`);
    }
    return asBigint;
  }
  if (value < min || value > max) {
    rangeError(`${label} out of range [${min}, ${max}]: ${value}`);
  }
  return value;
}

/** Range-validate a non-negative integer count/length given as `number`. */
function validateCount(value: number, max: number, label: string): number {
  if (!Number.isFinite(value) || !Number.isInteger(value)) {
    rangeError(`${label} must be a finite integer, got ${value}`);
  }
  if (value < 0) {
    rangeError(`${label} must not be negative, got ${value}`);
  }
  if (value > max) {
    rangeError(`${label} out of range [0, ${max}]: ${value}`);
  }
  return value;
}

/**
 * MessagePack writer. Collects immutable byte chunks and concatenates them
 * once in `finish()`.
 */
export class WireWriter {
  private chunks: Uint8Array[] = [];
  private length = 0;

  /** Append a fully formed byte chunk. */
  private push(bytes: Uint8Array): void {
    this.chunks.push(bytes);
    this.length += bytes.length;
  }

  /** Append raw bytes given as individual byte values. */
  private pushBytes(...bytes: number[]): void {
    this.push(new Uint8Array(bytes));
  }

  /**
   * Append `size` bytes filled by `fill` through a `DataView` (big-endian by
   * passing `false` as the littleEndian flag everywhere below).
   */
  private pushData(size: number, fill: (view: DataView) => void): void {
    const buffer = new ArrayBuffer(size);
    const bytes = new Uint8Array(buffer);
    const view = new DataView(buffer);
    fill(view);
    this.push(bytes);
  }

  // ── unsigned integers ─────────────────────────────────────────────────────

  /**
   * Unsigned integer with the shortest marker: positive fixint 0..127, then
   * uint8, uint16, uint32, uint64. Values above `Number.MAX_SAFE_INTEGER` must
   * be passed as `bigint`.
   */
  writeUnsigned(value: number | bigint): void {
    const v = validateInteger(value, 0n, U64_MAX, 'unsigned integer');
    if (v <= 0x7fn) {
      this.pushBytes(Number(v));
      return;
    }
    if (v <= BigInt(U8_MAX)) {
      this.pushBytes(UINT8, Number(v));
      return;
    }
    if (v <= BigInt(U16_MAX)) {
      this.pushData(3, (view) => {
        view.setUint8(0, UINT16);
        view.setUint16(1, Number(v), false);
      });
      return;
    }
    if (v <= BigInt(U32_MAX)) {
      this.pushData(5, (view) => {
        view.setUint8(0, UINT32);
        view.setUint32(1, Number(v), false);
      });
      return;
    }
    this.pushData(9, (view) => {
      view.setUint8(0, UINT64);
      view.setBigUint64(1, v, false);
    });
  }

  // ── signed integers ───────────────────────────────────────────────────────

  /**
   * Signed integer with the shortest marker exactly as `rmp` writes it:
   * non-negative values up to I64_MAX delegate to `writeUnsigned`; negative
   * values use negative fixint down to -32, then int8, int16, int32, int64.
   */
  writeSigned(value: number | bigint): void {
    const v = validateInteger(value, I64_MIN, I64_MAX, 'signed integer');
    if (v >= 0n) {
      this.writeUnsigned(v);
      return;
    }
    if (v >= -32n) {
      // negative fixint: the marker byte is 0x100 + value
      this.pushBytes(Number(0x100n + v));
      return;
    }
    if (v >= -128n) {
      this.pushBytes(INT8, Number(v & 0xffn));
      return;
    }
    if (v >= -32768n) {
      this.pushData(3, (view) => {
        view.setUint8(0, INT16);
        view.setInt16(1, Number(v), false);
      });
      return;
    }
    if (v >= -0x8000_0000n) {
      this.pushData(5, (view) => {
        view.setUint8(0, INT32);
        view.setInt32(1, Number(v), false);
      });
      return;
    }
    this.pushData(9, (view) => {
      view.setUint8(0, INT64);
      view.setBigInt64(1, v, false);
    });
  }

  // ── floats ────────────────────────────────────────────────────────────────

  /** Float64: marker `0xcb` plus eight big-endian bytes. */
  writeF64(value: number): void {
    if (!Number.isFinite(value)) {
      rangeError(`float64 must be finite, got ${value}`);
    }
    this.pushData(9, (view) => {
      view.setUint8(0, FLOAT64);
      view.setFloat64(1, value, false);
    });
  }

  /** Float32: marker `0xca` plus four big-endian bytes (explicit only). */
  writeF32(value: number): void {
    if (!Number.isFinite(value)) {
      rangeError(`float32 must be finite, got ${value}`);
    }
    // A finite float64 can still overflow float32: DataView.setFloat32 would
    // silently emit ±Infinity. Round-trip through a temporary 4-byte view to
    // detect that before appending anything.
    const probe = new DataView(new ArrayBuffer(4));
    probe.setFloat32(0, value, false);
    const asF32 = probe.getFloat32(0, false);
    if (!Number.isFinite(asF32)) {
      rangeError(`float32 out of range, ${value} does not fit in a finite float32`);
    }
    this.pushData(5, (view) => {
      view.setUint8(0, FLOAT32);
      view.setFloat32(1, value, false);
    });
  }

  // ── simple scalars ────────────────────────────────────────────────────────

  writeBool(value: boolean): void {
    this.pushBytes(value ? TRUE : FALSE);
  }

  writeNil(): void {
    this.pushBytes(NIL);
  }

  // ── strings ───────────────────────────────────────────────────────────────

  /**
   * UTF-8 string: fixstr up to 31 bytes, then str8, str16, str32. The length
   * that decides the marker is the UTF-8 byte length, not the code-point
   * count.
   */
  writeStr(value: string): void {
    const payload = encoder.encode(value);
    const n = validateCount(payload.length, U32_MAX, 'string byte length');
    if (n <= 31) {
      this.pushBytes(0xa0 | n);
    } else if (n <= U8_MAX) {
      this.pushBytes(STR8, n);
    } else if (n <= U16_MAX) {
      this.pushData(3, (view) => {
        view.setUint8(0, STR16);
        view.setUint16(1, n, false);
      });
    } else {
      this.pushData(5, (view) => {
        view.setUint8(0, STR32);
        view.setUint32(1, n, false);
      });
    }
    this.push(payload);
  }

  // ── binary ────────────────────────────────────────────────────────────────

  /** Binary payload: bin8 up to 255 bytes, then bin16, bin32. */
  writeBin(value: Uint8Array): void {
    const n = validateCount(value.length, U32_MAX, 'bin byte length');
    if (n <= U8_MAX) {
      this.pushBytes(BIN8, n);
    } else if (n <= U16_MAX) {
      this.pushData(3, (view) => {
        view.setUint8(0, BIN16);
        view.setUint16(1, n, false);
      });
    } else {
      this.pushData(5, (view) => {
        view.setUint8(0, BIN32);
        view.setUint32(1, n, false);
      });
    }
    this.push(value.slice());
  }

  // ── collection headers ────────────────────────────────────────────────────

  /**
   * Map header for `count` entries: fixmap up to 15, then map16, map32.
   * Entries themselves are written by the caller (key then value each).
   */
  writeMapHeader(count: number): void {
    const n = validateCount(count, U32_MAX, 'map entry count');
    if (n <= 15) {
      this.pushBytes(0x80 | n);
    } else if (n <= U16_MAX) {
      this.pushData(3, (view) => {
        view.setUint8(0, MAP16);
        view.setUint16(1, n, false);
      });
    } else {
      this.pushData(5, (view) => {
        view.setUint8(0, MAP32);
        view.setUint32(1, n, false);
      });
    }
  }

  /** Array header for `count` elements: fixarray up to 15, then array16, array32. */
  writeArrayHeader(count: number): void {
    const n = validateCount(count, U32_MAX, 'array element count');
    if (n <= 15) {
      this.pushBytes(0x90 | n);
    } else if (n <= U16_MAX) {
      this.pushData(3, (view) => {
        view.setUint8(0, ARRAY16);
        view.setUint16(1, n, false);
      });
    } else {
      this.pushData(5, (view) => {
        view.setUint8(0, ARRAY32);
        view.setUint32(1, n, false);
      });
    }
  }

  // ── ext ───────────────────────────────────────────────────────────────────

  /**
   * Extension value in the canonical shortest form: fixext 1/2/4/8/16 for
   * exactly those payload sizes, otherwise ext8/ext16/ext32. The ext type
   * number is a single signed byte (-128..127); the payload is copied
   * verbatim.
   */
  writeExt(extType: number, data: Uint8Array): void {
    const type = validateInteger(extType, -128n, 127n, 'ext type number');
    const n = validateCount(data.length, U32_MAX, 'ext payload length');
    const typeByte = Number(type) & 0xff;
    const fixextIndex = FIXEXT_SIZES.indexOf(n);
    if (fixextIndex >= 0) {
      this.pushBytes(FIXEXT1 + fixextIndex, typeByte);
    } else if (n <= U8_MAX) {
      this.pushBytes(EXT8, n, typeByte);
    } else if (n <= U16_MAX) {
      this.pushData(3, (view) => {
        view.setUint8(0, EXT16);
        view.setUint16(1, n, false);
      });
      this.pushBytes(typeByte);
    } else {
      this.pushData(5, (view) => {
        view.setUint8(0, EXT32);
        view.setUint32(1, n, false);
      });
      this.pushBytes(typeByte);
    }
    this.push(data.slice());
  }

  // ── generic value tree ─────────────────────────────────────────────────────

  /**
   * Re-encode a generic `WireValue` tree read back by `StrictReader.readValue`:
   * arrays, ordered maps with integer or string keys, bin vs str, ext, the
   * boxed `WireF32`/`WireF64` marker widths, and integers with the shortest
   * marker. A plain integer `number`/`bigint` uses the signed shortest-marker
   * rules; a non-integer `number` is written as float64.
   */
  writeValue(value: WireValue): void {
    if (value === null) {
      this.writeNil();
      return;
    }
    if (typeof value === 'boolean') {
      this.writeBool(value);
      return;
    }
    if (typeof value === 'bigint') {
      if (value >= 0n) {
        this.writeUnsigned(value);
      } else {
        this.writeSigned(value);
      }
      return;
    }
    if (typeof value === 'number') {
      if (Number.isSafeInteger(value)) {
        this.writeSigned(value);
      } else {
        this.writeF64(value);
      }
      return;
    }
    if (typeof value === 'string') {
      this.writeStr(value);
      return;
    }
    if (value instanceof Uint8Array) {
      this.writeBin(value);
      return;
    }
    if (isWireF32(value)) {
      this.writeF32(value.f32);
      return;
    }
    if (isWireF64(value)) {
      this.writeF64(value.f64);
      return;
    }
    if (isWireExt(value)) {
      this.writeExt(value.extType, value.data);
      return;
    }
    if (Array.isArray(value)) {
      this.writeArrayHeader(value.length);
      for (const item of value) {
        this.writeValue(item);
      }
      return;
    }
    if (isWireMap(value)) {
      this.writeMapHeader(value.entries.length);
      for (const entry of value.entries) {
        this.writeKey(entry.key);
        this.writeValue(entry.value);
      }
      return;
    }
    throw new TypeError(`writeValue cannot encode ${typeof value}`);
  }

  /** Map key: a string key as str, a bin key as bin (the Rust canonical
   * form keeps the bin tag); an integer key as unsigned/signed by sign. */
  private writeKey(key: WireKey): void {
    if (typeof key === 'string') {
      this.writeStr(key);
      return;
    }
    if (key instanceof Uint8Array) {
      this.writeBin(key);
      return;
    }
    if (typeof key === 'bigint' ? key >= 0n : key >= 0) {
      this.writeUnsigned(key);
      return;
    }
    this.writeSigned(key);
  }

  // ── finish ────────────────────────────────────────────────────────────────

  /**
   * Concatenate every accumulated chunk into one fresh `Uint8Array`. The
   * writer resets afterwards and can be reused for a new message.
   */
  finish(): Uint8Array {
    const out = new Uint8Array(this.length);
    let offset = 0;
    for (const chunk of this.chunks) {
      out.set(chunk, offset);
      offset += chunk.length;
    }
    this.chunks = [];
    this.length = 0;
    return out;
  }
}
