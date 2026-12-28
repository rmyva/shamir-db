/**
 * Strict MessagePack reader for the numeric wire-dictionary form.
 *
 * TS mirror of the Rust strict decoder (`crates/query/shamir-query-types/src/wire/codec/strict_ids.rs`, `external_enum.rs`, `entry.rs`). Byte-level cursor over a `Uint8Array` — no `Buffer`,
 * no `@msgpack/msgpack`, because the library coerces integer map keys to strings.
 *
 * Every failure is a typed `WireStrictError`; a length that runs past the end of the buffer is a `decode` error, never a RangeError.
 */

import { WireStrictError, type WireStrictErrorKind } from './errors.js';

export { SLICE_DEPTH_BUDGET } from './slice-depth.js';

// ── MessagePack marker constants ─────────────────────────────────────────────

/** "never used" byte (0xc1) — rejected everywhere. */
const NEVER_USED = 0xc1;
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
const FIXEXT2 = 0xd5;
const FIXEXT4 = 0xd6;
const FIXEXT8 = 0xd7;
const FIXEXT16 = 0xd8;
const STR8 = 0xd9;
const STR16 = 0xda;
const STR32 = 0xdb;
const ARRAY16 = 0xdc;
const ARRAY32 = 0xdd;
const MAP16 = 0xde;
const MAP32 = 0xdf;

const MAX_SAFE = Number.MAX_SAFE_INTEGER;
const MAX_SAFE_BIGINT = BigInt(MAX_SAFE);

/** Physical container bound for ignored values, matching Rust `MAX_RAW_WIRE_DEPTH` (`crates/query/shamir-query-types/src/wire/preflight/raw_cursor.rs:22-28`). Root of skipped value is depth one. */
export const MAX_SKIP_DEPTH = 256;

function fail(kind: WireStrictErrorKind, message: string): never {
  throw new WireStrictError(kind, message);
}

function decodeFail(message: string): never {
  fail('decode', message);
}

function invalidIdentifier(message: string): never {
  fail('invalid-identifier', message);
}

function invalidShape(message: string): never {
  fail('invalid-shape', message);
}

function multipleEntries(): never {
  fail('multiple-entries', 'wire enum map must contain exactly one entry');
}

function positionalStruct(): never {
  fail('positional-struct', 'wire structs must use maps, not positional arrays');
}

/** True for the unsigned integer markers (positive fixint, uint8/16/32/64). */
function isUnsignedMarker(marker: number): boolean {
  return marker <= 0x7f || marker === UINT8 || marker === UINT16 || marker === UINT32 || marker === UINT64;
}

/** True for the signed integer markers (negative fixint, int8/16/32/64). */
function isSignedMarker(marker: number): boolean {
  return marker >= 0xe0 || marker === INT8 || marker === INT16 || marker === INT32 || marker === INT64;
}

function isMapMarker(marker: number): boolean {
  return (marker >= 0x80 && marker <= 0x8f) || marker === MAP16 || marker === MAP32;
}

function isArrayMarker(marker: number): boolean {
  return (marker >= 0x90 && marker <= 0x9f) || marker === ARRAY16 || marker === ARRAY32;
}

/** Plain enum-map key probe: bool/nil/float/ext/array/map markers whose serde `Unsigned` visitor default is invalid type (`strict_ids.rs:41-88`). */
function isNonIdKeyMarker(marker: number | undefined): boolean {
  if (marker === undefined) return false;
  return marker === NIL || marker === FALSE || marker === TRUE || marker === FLOAT32 || marker === FLOAT64 || marker === FIXEXT1 || marker === FIXEXT2 || marker === FIXEXT4 || marker === FIXEXT8 || marker === FIXEXT16 || marker === EXT8 || marker === EXT16 || marker === EXT32 || isArrayMarker(marker) || isMapMarker(marker);
}

// ── generic value representation ─────────────────────────────────────────────

/** A generic map key: integers survive as integers, strings as strings and
 * bin keys stay raw bytes (the Rust canonical re-encode keeps the bin tag). */
export type WireKey = number | bigint | string | Uint8Array;

/** A generic map: ordered entries, duplicates preserved exactly as on the wire. */
export interface WireMap {
  readonly entries: readonly WireMapEntry[];
}

export interface WireMapEntry {
  readonly key: WireKey;
  readonly value: WireValue;
}

/** An extension value; the reader never interprets the payload itself. */
export interface WireExt {
  readonly extType: number;
  readonly data: Uint8Array;
}

/**
 * An explicitly float32 value: boxed so the float32 marker (0xca) survives a
 * generic `readValue` → writer round trip instead of collapsing into `number`.
 */
export interface WireF32 {
  readonly f32: number;
}

/** An explicitly float64 value: boxed so the float64 marker (0xcb) survives. */
export interface WireF64 {
  readonly f64: number;
}

/** Fully parsed generic MessagePack value with integer keys preserved. */
export type WireValue =
  | null
  | boolean
  | number
  | bigint
  | string
  | Uint8Array
  | readonly WireValue[]
  | WireMap
  | WireExt
  | WireF32
  | WireF64;

// ── reader ───────────────────────────────────────────────────────────────────

/**
 * Strict streaming reader. All typed reads advance the cursor; any marker that
 * does not fit the requested type is a typed error, never an implicit coercion.
 */
export class StrictReader {
  private readonly bytes: Uint8Array;
  private pos = 0;
  private replyScope = false;
  /** Set after the whole-frame physical depth ledger was validated once. */
  private totalDepthValidated = false;

  constructor(bytes: Uint8Array) {
    this.bytes = bytes;
  }

  /** True inside a success-reply payload; nested reads default their
   * reply tolerance from this flag (unknown members skip, repeats refuse). */
  get tolerant(): boolean {
    return this.replyScope;
  }

  /** Run `body` with the reply context established, restored afterwards. */
  inReplyScope<T>(body: (reader: StrictReader) => T): T {
    const saved = this.replyScope;
    this.replyScope = true;
    try {
      return body(this);
    } finally {
      this.replyScope = saved;
    }
  }

  /** A second cursor at the same position, for looking ahead. */
  fork(): StrictReader {
    const ahead = new StrictReader(this.bytes);
    ahead.pos = this.pos;
    return ahead;
  }

  /** Bytes left unread (used by `finish`). */
  remaining(): number {
    return this.bytes.length - this.pos;
  }

  /** Rejects trailing bytes after the top-level value (Rust `entry.rs:55-59`). */
  finish(): void {
    if (this.pos !== this.bytes.length) {
      decodeFail('trailing bytes after MessagePack value');
    }
  }

  /**
   * Consume one arbitrary MessagePack value iteratively, without returning it. Container nesting
   * is bounded by the physical MAX_SKIP_DEPTH (root skipped value depth is one); exactly one value
   * is consumed. Float32 is accepted, unlike strict `readValue`; reserved/truncated forms are `decode`.
   */
  skipValue(maxDepth = MAX_SKIP_DEPTH, what = 'generic value'): void {
    // Virtual depth-zero root frame; each container adds a depth level.
    const remainingSlots: number[] = [1];
    while (remainingSlots.length > 0) {
      const parentIndex = remainingSlots.length - 1;
      const parentRemaining = remainingSlots[parentIndex];
      if (parentRemaining === undefined) {
        decodeFail('MessagePack input ended early');
      }
      if (parentRemaining === 0) {
        remainingSlots.pop();
        continue;
      }
      const valueDepth = remainingSlots.length;
      const marker = this.peekByte();
      if (marker === undefined) {
        decodeFail('MessagePack input ended early');
      }
      if (marker === NEVER_USED) {
        decodeFail('reserved MessagePack marker 0xc1');
      }

      let childSlots = 0;
      let isContainer = false;
      if (marker <= 0x7f || isSignedMarker(marker) || marker === UINT8 || marker === UINT16 || marker === UINT32 || marker === UINT64) {
        this.readSignedOrUnsigned();
      } else if (isMapMarker(marker)) {
        const count = this.readMapHeader();
        childSlots = count * 2;
        isContainer = true;
      } else if (isArrayMarker(marker)) {
        childSlots = this.readArrayHeader();
        isContainer = true;
      } else if ((marker >= 0xa0 && marker <= 0xbf) || marker === STR8 || marker === STR16 || marker === STR32) {
        this.readStr();
      } else {
        switch (marker) {
          case NIL:
            this.readNil();
            break;
          case FALSE:
          case TRUE:
            this.readBool();
            break;
          case BIN8:
          case BIN16:
          case BIN32:
            this.readBin();
            break;
          case FLOAT64:
            this.readF64();
            break;
          case FLOAT32:
            // Parsed manually: `readF64` rejects float32, but IgnoredAny accepts it.
            this.readU8();
            this.take(4);
            break;
          case FIXEXT1:
          case FIXEXT2:
          case FIXEXT4:
          case FIXEXT8:
          case FIXEXT16:
          case EXT8:
          case EXT16:
          case EXT32:
            this.readExtAny();
            break;
          default:
            decodeFail('unsupported MessagePack marker');
        }
      }

      if (isContainer && valueDepth > maxDepth) {
        decodeFail(`${what}: nested depth budget exceeded`);
      }
      remainingSlots[parentIndex] = parentRemaining - 1;
      if (isContainer && childSlots > 0) {
        remainingSlots.push(childSlots);
      }
    }
  }

  /**
   * Lane #2618: skip one unknown member's whole value under the TOTAL
   * physical ledger — the Rust raw cursor charges EVERY container of the
   * frame, enclosing ones included, against `MAX_RAW_WIRE_DEPTH`, never a
   * local graph budget. The FIRST skip validates the whole frame ONCE (a
   * fresh cursor re-walks all bytes; the frame is exactly one root value)
   * and refuses when any container sits past `MAX_SKIP_DEPTH`; later skips
   * are already covered and the local bound is never derived from input.
   */
  skipUnknownValue(what: string): void {
    if (!this.totalDepthValidated) {
      this.totalDepthValidated = true;
      new StrictReader(this.bytes).skipValue(MAX_SKIP_DEPTH, what);
    }
    this.skipValue(MAX_SKIP_DEPTH, what);
  }

  /** Next byte without consuming it; `undefined` when the input is exhausted. */
  peekByte(): number | undefined {
    const index = this.pos;
    if (index >= this.bytes.length) {
      return undefined;
    }
    const byte = this.bytes[index];
    return byte === undefined ? undefined : byte;
  }

  private take(count: number): number {
    const start = this.pos;
    if (start + count > this.bytes.length) {
      decodeFail('MessagePack input ended early');
    }
    this.pos = start + count;
    const first = this.bytes[start];
    if (first === undefined) {
      decodeFail('MessagePack input ended early');
    }
    return first;
  }

  private readU8(): number {
    return this.take(1);
  }

  private readU16(): number {
    return (this.readU8() << 8) | this.readU8();
  }

  private readU32(): number {
    return ((this.readU8() << 24) | (this.readU8() << 16) | (this.readU8() << 8) | this.readU8()) >>> 0;
  }

  /**
   * Unsigned wire identifier: positive fixint or uint8/16/32/64 in ANY width (as the Rust
   * decoder accepts). A uint64 above `Number.MAX_SAFE_INTEGER` is returned as `bigint`,
   * everything else as `number`. Any other marker is `invalid-identifier` — but only after
   * its encoded payload was fully parsed/validated, so truncation and bad UTF-8 stay `decode`.
   */
  readIdentifier(what = 'generic value'): number | bigint {
    const marker = this.peekByte();
    if (marker === undefined) {
      decodeFail('MessagePack input ended early');
    }
    if (marker <= 0x7f) {
      this.pos += 1;
      return marker;
    }
    switch (marker) {
      case UINT8:
        this.readU8();
        return this.readU8();
      case UINT16:
        this.readU8();
        return this.readU16();
      case UINT32:
        this.readU8();
        return this.readU32();
      case UINT64: {
        this.readU8();
        const value = this.readU64Raw();
        return value <= MAX_SAFE_BIGINT ? Number(value) : value;
      }
      default:
        break;
    }
    // Disallowed marker: fully parse it as a generic MessagePack value first, exactly as
    // serde's permissive byte-level parser would; truncated lengths/payloads and malformed UTF-8
    // surface as `decode`; only a complete value reaches the rejection below.
    this.skipValue(MAX_SKIP_DEPTH, what);
    invalidIdentifier('wire identifier must use an unsigned MessagePack integer');
  }

  /** Map entry count: fixmap, map16, map32; any other marker is a `decode` error. */
  readMapHeader(): number {
    const marker = this.readU8();
    if (marker >= 0x80 && marker <= 0x8f) {
      return marker & 0x0f;
    }
    switch (marker) {
      case MAP16:
        return this.readU16();
      case MAP32:
        return this.readU32();
      default:
        decodeFail('expected a MessagePack map header');
    }
  }

  /** Array element count: fixarray, array16, array32; any other marker is a `decode` error. */
  readArrayHeader(): number {
    const marker = this.readU8();
    if (marker >= 0x90 && marker <= 0x9f) {
      return marker & 0x0f;
    }
    switch (marker) {
      case ARRAY16:
        return this.readU16();
      case ARRAY32:
        return this.readU32();
      default:
        decodeFail('expected a MessagePack array header');
    }
  }

  /**
   * Struct-site header: a map yields its entry count; a positional array is `positional-struct`;
   * anything else is `invalid-shape`.
   */
  readStructHeader(): number {
    const marker = this.peekByte();
    if (marker === undefined) {
      decodeFail('MessagePack input ended at a struct site');
    }
    if (isArrayMarker(marker)) {
      this.readArrayHeader();
      positionalStruct();
    }
    if (isMapMarker(marker)) {
      return this.readMapHeader();
    }
    invalidShape('wire struct must be a map');
  }

  /** Raw str payload (fixstr/str8/16/32) WITHOUT UTF-8 validation (`rmp-serde` `read_str_data` fallback). */
  readStrBytes(): Uint8Array {
    const marker = this.readU8();
    let length: number;
    if (marker >= 0xa0 && marker <= 0xbf) {
      length = marker & 0x1f;
    } else {
      switch (marker) {
        case STR8:
          length = this.readU8();
          break;
        case STR16:
          length = this.readU16();
          break;
        case STR32:
          length = this.readU32();
          break;
        default:
          decodeFail('expected a MessagePack string');
      }
    }
    return this.takeSlice(length);
  }

  /** UTF-8 string (fixstr, str8/16/32) decoded with a FATAL decoder that preserves U+FEFF. */
  readStr(): string {
    const slice = this.readStrBytes();
    const decoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });
    try {
      return decoder.decode(slice);
    } catch {
      decodeFail('invalid UTF-8 in MessagePack string');
    }
  }

  /** Binary payload (bin8/16/32) as a fresh `Uint8Array`. */
  readBin(): Uint8Array {
    const marker = this.readU8();
    let length: number;
    switch (marker) {
      case BIN8:
        length = this.readU8();
        break;
      case BIN16:
        length = this.readU16();
        break;
      case BIN32:
        length = this.readU32();
        break;
      default:
        decodeFail('expected a MessagePack bin');
    }
    return this.takeSlice(length);
  }

  private takeSlice(length: number): Uint8Array {
    const start = this.pos;
    if (start + length > this.bytes.length) {
      decodeFail('MessagePack input ended early');
    }
    this.pos = start + length;
    return this.bytes.slice(start, this.pos);
  }

  /** Boolean: the `true`/`false` markers only. */
  readBool(): boolean {
    const marker = this.readU8();
    if (marker === TRUE) {
      return true;
    }
    if (marker === FALSE) {
      return false;
    }
    decodeFail('expected a MessagePack bool');
  }

  /** Nil marker; any other marker is a `decode` error. */
  readNil(): void {
    const marker = this.readU8();
    if (marker !== NIL) {
      decodeFail('expected MessagePack nil');
    }
  }

  /** Unsigned value (any unsigned marker width) as `bigint`. */
  readU64(): bigint {
    const marker = this.readU8();
    if (marker <= 0x7f) {
      return BigInt(marker);
    }
    switch (marker) {
      case UINT8:
        return BigInt(this.readU8());
      case UINT16:
        return BigInt(this.readU16());
      case UINT32:
        return BigInt(this.readU32());
      case UINT64:
        return this.readU64Raw();
      default:
        decodeFail('expected an unsigned MessagePack integer');
    }
  }

  private readU64Raw(): bigint {
    let value = 0n;
    for (let i = 0; i < 8; i += 1) {
      value = (value << 8n) | BigInt(this.readU8());
    }
    return value;
  }

  /**
   * Signed value as `bigint`, accepting any integer marker exactly as serde's i64 visitor
   * does: positive fixint and the unsigned widths count as their non-negative value;
   * negative fixint and int8/16/32/64 as their signed value. Any other marker is a `decode` error.
   */
  readI64(): bigint {
    const marker = this.readU8();
    if (marker <= 0x7f) {
      return BigInt(marker);
    }
    if (marker >= 0xe0) {
      return BigInt(marker - 0x100);
    }
    switch (marker) {
      case UINT8:
        return BigInt(this.readU8());
      case UINT16:
        return BigInt(this.readU16());
      case UINT32:
        return BigInt(this.readU32());
      case UINT64:
        return this.readU64Raw();
      case INT8: {
        const byte = this.readU8();
        return BigInt(byte < 0x80 ? byte : byte - 0x100);
      }
      case INT16: {
        const raw = this.readU16();
        return BigInt(raw < 0x8000 ? raw : raw - 0x10000);
      }
      case INT32: {
        const raw = this.readU32();
        return BigInt(raw < 0x80000000 ? raw : raw - 0x100000000);
      }
      case INT64: {
        const raw = this.readU64Raw();
        return raw >= 0x8000000000000000n ? raw - 0x10000000000000000n : raw;
      }
      default:
        decodeFail('expected a signed MessagePack integer');
    }
  }

  /**
   * Float64: the float64 marker only (0xcb + eight big-endian bytes). Float32 is rejected —
   * use `readF32` for an explicitly typed float32 position.
   */
  readF64(): number {
    const marker = this.readU8();
    if (marker !== FLOAT64) {
      decodeFail(marker === FLOAT32 ? 'float32 is not accepted on the strict wire reader' : 'expected a float64 MessagePack value');
    }
    let bits = 0n;
    for (let i = 0; i < 8; i += 1) {
      bits = (bits << 8n) | BigInt(this.readU8());
    }
    const scratch = new DataView(new ArrayBuffer(8));
    scratch.setBigUint64(0, bits, false);
    return scratch.getFloat64(0, false);
  }

  /**
   * Float32: the float32 marker only (0xca + four big-endian bytes), decoded through a
   * `DataView` as an explicitly typed scalar-position read. Float64 stays the exclusive
   * domain of `readF64`.
   */
  readF32(): number {
    const marker = this.readU8();
    if (marker !== FLOAT32) {
      decodeFail('expected a float32 MessagePack value');
    }
    const start = this.pos;
    this.take(4);
    const view = new DataView(this.bytes.buffer, this.bytes.byteOffset + start, 4);
    return view.getFloat32(0, false);
  }

  /**
   * Extension value (fixext1/2/4/8/16, ext8/16/32). `expected` is the set of ext
   * type numbers this position accepts: an unexpected ext type or a non-ext value
   * is `invalid-shape`. The payload is returned untouched; the reader never interprets it.
   */
  readExt(expected: ReadonlySet<number>): WireExt {
    const marker = this.readU8();
    let extType: number;
    let length: number;
    switch (marker) {
      case FIXEXT1:
        extType = this.readExtType();
        length = 1;
        break;
      case FIXEXT2:
        extType = this.readExtType();
        length = 2;
        break;
      case FIXEXT4:
        extType = this.readExtType();
        length = 4;
        break;
      case FIXEXT8:
        extType = this.readExtType();
        length = 8;
        break;
      case FIXEXT16:
        extType = this.readExtType();
        length = 16;
        break;
      case EXT8:
        length = this.readU8();
        extType = this.readExtType();
        break;
      case EXT16:
        length = this.readU16();
        extType = this.readExtType();
        break;
      case EXT32:
        length = this.readU32();
        extType = this.readExtType();
        break;
      default:
        invalidShape('expected a MessagePack ext value');
    }
    // Consume and copy the payload first: a truncated payload must report `decode` even when the ext type is unexpected.
    const data = this.takeSlice(length);
    if (!expected.has(extType)) {
      invalidShape(`unexpected ext type ${extType}`);
    }
    return { extType, data };
  }

  /** Ext type byte, read as a signed i8 exactly as the wire defines it. */
  private readExtType(): number {
    const byte = this.readU8();
    return byte < 0x80 ? byte : byte - 0x100;
  }

  /**
   * Full generic value parse with integer keys preserved: an integer map key stays a
   * number/bigint and a string key stays a string, so `{0: "a"}` and `{"0": "a"}` are
   * distinguishable. Map entries keep wire order; duplicate keys are preserved, never
   * collapsed. Float32 and float64 are boxed as `WireF32`/`WireF64` so their marker
   * width survives a round trip.
   */
  readValue(depth = 1): WireValue {
    const marker = this.peekByte();
    if (marker === undefined) {
      decodeFail('MessagePack input ended early');
    }
    if (marker === NEVER_USED) {
      decodeFail('reserved MessagePack marker 0xc1');
    }
    if (depth > MAX_SKIP_DEPTH && (isMapMarker(marker) || isArrayMarker(marker))) {
      decodeFail('generic value: nested depth budget exceeded');
    }
    if (marker <= 0x7f || isSignedMarker(marker)) {
      return this.readSignedOrUnsigned();
    }
    if (isMapMarker(marker)) {
      return this.readMapEntries(depth);
    }
    if (isArrayMarker(marker)) {
      const count = this.readArrayHeader();
      const items: WireValue[] = [];
      for (let i = 0; i < count; i += 1) {
        items.push(this.readValue(depth + 1));
      }
      return items;
    }
    if ((marker >= 0xa0 && marker <= 0xbf) || marker === STR8 || marker === STR16 || marker === STR32) {
      return this.readStr();
    }
    switch (marker) {
      case NIL:
        this.readNil();
        return null;
      case FALSE:
      case TRUE:
        return this.readBool();
      case BIN8:
      case BIN16:
      case BIN32:
        return this.readBin();
      case FLOAT64:
        return { f64: this.readF64() };
      case FIXEXT1:
      case FIXEXT2:
      case FIXEXT4:
      case FIXEXT8:
      case FIXEXT16:
      case EXT8:
      case EXT16:
      case EXT32:
        return this.readExtAny();
      case UINT8:
      case UINT16:
      case UINT32:
      case UINT64:
        return this.readSignedOrUnsigned();
      case FLOAT32:
        return { f32: this.readF32() };
      default:
        decodeFail('unsupported MessagePack marker in generic value');
    }
  }

  private readSignedOrUnsigned(): number | bigint {
    const marker = this.readU8();
    if (marker <= 0x7f) {
      return marker;
    }
    if (marker >= 0xe0) {
      return marker - 0x100;
    }
    switch (marker) {
      case UINT8:
        return this.readU8();
      case UINT16:
        return this.readU16();
      case UINT32:
        return this.readU32();
      case UINT64: {
        const value = this.readU64Raw();
        return value <= MAX_SAFE_BIGINT ? Number(value) : value;
      }
      case INT8: {
        const byte = this.readU8();
        return byte < 0x80 ? byte : byte - 0x100;
      }
      case INT16: {
        const raw = this.readU16();
        return raw < 0x8000 ? raw : raw - 0x10000;
      }
      case INT32: {
        const raw = this.readU32();
        return raw < 0x80000000 ? raw : raw - 0x100000000;
      }
      case INT64: {
        const raw = this.readU64Raw();
        const negative = raw >= 0x8000000000000000n;
        const value = negative ? raw - 0x10000000000000000n : raw;
        const magnitude = negative ? -value : value;
        return magnitude <= MAX_SAFE_BIGINT ? Number(value) : value;
      }
      default:
        decodeFail('expected a MessagePack integer');
    }
  }

  private readMapEntries(depth = 1): WireMap {
    const count = this.readMapHeader();
    const entries: WireMapEntry[] = [];
    for (let i = 0; i < count; i += 1) {
      const key = this.readKey();
      const value = this.readValue(depth + 1);
      entries.push({ key, value });
    }
    return { entries };
  }

  /** Map entry key: unsigned/signed integer, string or raw bin; anything else is a `decode` error. */
  readKey(): WireKey {
    const marker = this.peekByte();
    if (marker === undefined) {
      decodeFail('MessagePack input ended early');
    }
    if (marker <= 0x7f || isSignedMarker(marker) || marker === UINT8 || marker === UINT16 || marker === UINT32 || marker === UINT64) {
      return this.readSignedOrUnsigned();
    }
    if ((marker >= 0xa0 && marker <= 0xbf) || marker === STR8 || marker === STR16 || marker === STR32) {
      return this.readStr();
    }
    if (marker === BIN8 || marker === BIN16 || marker === BIN32) {
      return this.readBin();
    }
    decodeFail('unsupported MessagePack map key marker');
  }

  private readExtAny(): WireExt {
    // Generic parse: accept every ext type, but do not interpret the payload.
    const all = new Set<number>();
    for (let t = -128; t <= 127; t += 1) {
      all.add(t);
    }
    return this.readExt(all);
  }
}

// ── externally tagged enum helper ────────────────────────────────────────────

/** One declared variant of an externally tagged wire enum. */
export type ExternalEnumVariant<T> =
  | { readonly id: number; readonly unit: true; readonly refuseMapForm?: true }
  | { readonly id: number; readonly unit: false; readonly readPayload: (reader: StrictReader) => T };

/** A decoded enum value: the variant id plus its payload (`undefined` for units). */
export interface ExternalEnumValue<T> {
  readonly id: number;
  readonly value: T | undefined;
}

/**
 * Externally tagged enum grammar, exactly as the Rust derive (`external_enum.rs`)
 * and `StrictIds` accept it: a bare unsigned id is accepted only for a UNIT variant
 * (bare payload-variant id is `invalid-shape`, unknown id is `invalid-identifier`);
 * one-entry map `{id: payload}`, units `{id: nil}`; non-plain multi-entry maps are
 * `multiple-entries` only AFTER the first entry parsed (Rust order); empty map/nil/
 * string/array at the enum site are `invalid-shape`; string/bytes/signed id is
 * `invalid-identifier`.
 *
 * Plain-Serde classes (pass `{ unknownUnsignedIdentifier: 'decode' }`; non-plain unchanged
 * byte-for-byte), gated ONLY for `plain` — per `strict_ids.rs:41-88` (Unsigned visitor: no
 * bool override; signed/string/bytes rejected at :54-85) and `entry.rs:67-95`: nil, complete
 * wrong-shape array/bool/scalar, empty map, bare payload id, multi-entry map, unknown unsigned
 * id, bad first payload, unit-non-nil → decode; string tag, signed/bytes identifier, unknown
 * signed → invalid-identifier; truncation stays decode. Decode/identifier errors map through
 * `entry.rs:53-54` / `entry.rs:67-77`.
 */
export function readExternalEnum<T>(
  reader: StrictReader,
  variants: readonly ExternalEnumVariant<T>[],
  what = 'generic value',
  options?: {
    readonly unknownUnsignedIdentifier?: 'decode';
    /** Hand-written visitors that refuse a bare payload id as an identifier. */
    readonly barePayloadIdentifier?: 'invalid-identifier';
  },
): ExternalEnumValue<T> {
  const unknownId: () => never = () =>
    options?.unknownUnsignedIdentifier === 'decode'
      ? decodeFail('no wire enum variant owns this identifier')
      : invalidIdentifier('no wire enum variant owns this identifier');

  const plain = options?.unknownUnsignedIdentifier === 'decode';
  const wrongEnumMapShape: (message: string) => never = (message: string) =>
    plain ? decodeFail(message) : invalidShape(message);
  const extraEntries: () => never = () =>
    plain ? decodeFail('wire enum map must contain exactly one entry') : multipleEntries();

  const unitById = new Map<number, Extract<ExternalEnumVariant<T>, { unit: true }>>();
  const payloadById = new Map<number, Extract<ExternalEnumVariant<T>, { unit: false }>>();
  for (const variant of variants) {
    if (variant.unit) {
      unitById.set(variant.id, variant);
    } else {
      payloadById.set(variant.id, variant);
    }
  }

  const marker = reader.peekByte();
  if (marker === undefined) {
    decodeFail('MessagePack input ended at an enum site');
  }

  if (isUnsignedMarker(marker)) {
    const id = reader.readIdentifier(what);
    if (typeof id === 'bigint') {
      unknownId();
    }
    if (unitById.has(id)) {
      return { id, value: undefined };
    }
    if (payloadById.has(id)) {
      if (options?.barePayloadIdentifier === 'invalid-identifier') unknownId();
      wrongEnumMapShape('a bare identifier cannot carry a payload variant');
    }
    unknownId();
  }

  if (isSignedMarker(marker)) {
    // Consume/validate the full signed value first: a truncated int8/16/32/64 payload surfaces as `decode`, not `invalid-identifier`.
    reader.readIdentifier(what);
    invalidIdentifier('wire identifier must use an unsigned MessagePack integer');
  }

  // Plain mode: nil at the enum site is `decode` (subscription_tests.rs:309); nil is a complete single-byte value.
  if (plain && marker === NIL) {
    decodeFail('wire enum must not be nil');
  }

  if (isMapMarker(marker)) {
    const count = reader.readMapHeader();
    if (count === 0) {
      wrongEnumMapShape('wire enum map must contain exactly one entry');
    }
    if (plain && count > 1) {
      decodeFail('wire enum map must contain exactly one entry');
    }
    if (plain && isNonIdKeyMarker(reader.peekByte())) {
      // Plain only (`strict_ids.rs:41-88`, `entry.rs:67-95`): the Unsigned visitor has no bool
      // override, so a complete non-id key (bool/nil/float/ext) is serde's invalid type → decode;
      // signed/string/bin keys keep invalid-identifier via readIdentifier; truncation stays decode.
      reader.skipValue(MAX_SKIP_DEPTH, what);
      decodeFail('wire enum map key must be an unsigned MessagePack integer');
    }
    const id = reader.readIdentifier(what);
    if (typeof id === 'bigint') {
      unknownId();
    }
    const payload = payloadById.get(id);
    let value: T | undefined;
    if (payload !== undefined) {
      value = payload.readPayload(reader);
    } else if (unitById.has(id)) {
      if (unitById.get(id)?.refuseMapForm === true) {
        // Hand-written visitors that refuse the map form of a unit id
        // (filter_value_decoder.rs `visit_map`: `if id == 0` -> invalid-shape).
        invalidShape('wire enum map cannot wrap this unit variant id');
      }
      reader.readNil();
    } else {
      unknownId();
    }
    if (count > 1) {
      // Rust `external_enum.rs` order (non-plain only): the second entry's key must parse before `multiple-entries`.
      reader.skipValue(MAX_SKIP_DEPTH, what);
      extraEntries();
    }
    return { id, value };
  }

  // Array markers classified BEFORE the generic skip: only the COMPLETE header is parsed, then rejected — plain `decode`, non-plain `invalid-shape`.
  if (isArrayMarker(marker)) {
    reader.readArrayHeader();
    wrongEnumMapShape('wire enum must be an unsigned unit index or map');
  }

  // Bare string/bin tag in plain mode: fully parsed (UTF-8 validated), then `invalid-identifier` (`strict_ids.rs:78-88`); non-plain keeps `invalid-shape`.
  const isStrMarker = (marker >= 0xa0 && marker <= 0xbf) || marker === STR8 || marker === STR16 || marker === STR32 || marker === BIN8 || marker === BIN16 || marker === BIN32;
  if (isStrMarker && plain) {
    reader.skipValue(MAX_SKIP_DEPTH, what);
    invalidIdentifier('string or bin enum tag is not a valid numeric wire identifier');
  }

  // Any other wrong shape is fully consumed/validated by `skipValue` first: truncated → `decode`, complete → plain `decode` / non-plain `invalid-shape`.
  reader.skipValue(MAX_SKIP_DEPTH, what);
  wrongEnumMapShape('wire enum must be an unsigned unit index or map');
}

/** Lane #2618 shared unknown-member arm: skip the whole value under the
 * TOTAL physical ledger (`StrictReader.skipUnknownValue`); a REPEAT of the
 * same unknown id stays `decode`. */
export function skipUnknownMember(
  reader: StrictReader,
  key: number | bigint,
  what: string,
  seen: Set<number | bigint>,
): void {
  if (seen.has(key)) {
    fail('decode', `${what}: duplicate unknown member id ${String(key)}`);
  }
  seen.add(key);
  reader.skipUnknownValue(what);
}
