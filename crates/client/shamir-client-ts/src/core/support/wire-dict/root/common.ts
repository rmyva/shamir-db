import { UnsupportedRootVariantError, WireStrictError } from '../primitives/errors.js';
import { StrictReader, readExternalEnum, MAX_SKIP_DEPTH, type ExternalEnumVariant, type WireValue } from '../primitives/reader.js';
import { writeScalar, type ScalarType } from '../primitives/scalars.js';
import { WireWriter } from '../primitives/writer.js';
import type { RootPayloadEncoders, RootPayloadReaders } from './payload.js';

export type RootName = 'DbRequest' | 'DbResponse';

export interface RootVariantEntry {
  readonly id: number;
  readonly unit: boolean;
  readonly rust: string;
}

export type RootVariantTable = Readonly<Record<string, RootVariantEntry>>;

/**
 * Terminal field type tags of the generated payload tables — the same closed
 * list the generator defines (`TERMINAL_TYPE_TAGS` in `ids/generate-ids.ts`).
 * `bytes` is the serde_bytes bin form of `Vec<u8>`. A member whose `type`
 * names none of these tags carries a nested slice type (see `./nested.ts`
 * and the generated `ids/generated/nested.gen.ts` tables).
 */
export type TerminalFieldType =
  | 'u8'
  | 'u16'
  | 'u32'
  | 'u64'
  | 'i8'
  | 'i16'
  | 'i32'
  | 'i64'
  | 'f64'
  | 'bool'
  | 'string'
  | 'bytes'
  | 'string-array'
  // Round numeric-fkts20: the numeric `IdPath` member form (`read/core/
  // field_path.rs`) — a NONEMPTY array of NONZERO unsigned `u64` field ids;
  // also the element form of the exact `Vec<IdPath>` member (`CreateIndexOp`
  // fields/include, `vec: true`). The strictness (nonempty, nonzero) lives
  // HERE in the shared terminal reader, not in the generated table tag.
  | 'u64-array'
  // Round C4d: the fixed-length BYTE array member (`[u8; N]`, pinned `len`):
  // a msgpack ARRAY of N unsigned 0..255 integers, NOT a bin frame (the
  // `SchemaMigrationPredecessor` checksum goldens,
  // `schema_migration_admin_op_tests.rs` `PLAN_NUMERIC` lines 191-199 and
  // `NAMED_APPLY` lines 133-135: `dc 00 20` + 32 bytes).
  | 'byte-array'
  // Round C4f: the closed base58 `RecordId` MEMBER form (`with =
  // record_id_string` / `::option` / `id_as_base58_string`, `scalars/
  // record_id_string.rs`): a msgpack STRING of the canonical base58btc text
  // of the 16 raw id bytes — the named-form TS value is the string itself.
  | 'record-id-base58'
  // Round numeric-fkts16d (task #2353): the fixed 16-byte dictionary-instance
  // token (`Inc`, the interner op members). The wire form is a FIXED MessagePack
  // BIN16 — the exact `0xc4 0x10` header + 16 bytes — NOT the wider bin widths
  // and NOT the `byte-array` integer form. Pinned by batch_op_tests.rs 831–851
  // (op 60 member 2 and op 61 member 2 both carry `c4 10` + 16 zero bytes).
  | 'bin16';

export interface RootStructField {
  readonly index: number;
  readonly wire: string;
  /** A terminal type tag or the name of a nested slice type. */
  readonly type: string;
  /**
   * Pinned fixed length of a `[String; N]` member (round C4c-1, the
   * `ResourceRef` Store/Table members): the read count and the write count
   * must equal it exactly.
   */
  readonly len?: number;
  /** True for `Option<T>` members: `None` decodes as `null`, encodes as nil. */
  readonly option: boolean;
  /**
   * Round grammar: true for the pinned DOUBLE-OPTION member
   * (`Option<Option<u64>>` with `deserialize_double_option`): the key ABSENT
   * in the named form is the outer `None` (no `dv` is emitted), the key
   * `null` is `Some(None)` (wire nil), the key's number is `Some(Some(v))`.
   */
  readonly double?: true;
  /** True for `Vec` of a nested slice type. */
  readonly vec?: true;
  /** Pinned Rust `default` value (the decode result when the member is absent). */
  readonly dv?: unknown;
  /** Serde facts as `[name]` or `[name, value]` pairs (e.g. `['with', 'serde_bytes']`). */
  readonly serde: readonly (readonly [name: string] | readonly [name: string, value: string])[];
}

/** Generated payload field tables: wire variant name → fields in declaration order. */
export type RootPayloadFieldTables = Readonly<Record<string, readonly RootStructField[]>>;

/** The msgpack nil marker, shared with the payload engine (`./payload.ts`). */
export const NIL = 0xc0;

// ── Round C4f: the base58 `RecordId` member form ─────────────────────────
// The wire rule of `wire/scalars/record_id_string.rs`: the member value is a
// msgpack STRING of the canonical base58btc text of the 16 raw bytes
// (`serializer.collect_str`, lines 7-9); the strict visitor (lines 57-77)
// rejects every bin payload (even the ASCII of the canonical token) and
// every text that does not decode back to exactly 16 bytes or is not the
// canonical re-encoding of them (`RecordId::from_str` + the explicit
// `id.to_string() != value` canonical check at line 72) — all of these are
// serde `custom` errors, i.e. the `decode` class. Alphabet:
// `shamir-types/src/types/basic/base.rs:6` (base58btc). Pinned by the exact
// numeric goldens of `converted/admin_side/schema_migration_admin_op_tests.rs`
// (STATUS_NUMERIC lines 177-185: `b0` + 16 ASCII '1') and
// `converted/batch_side/small_ops/corrupt_record_ref_tests.rs` (ZERO_ID
// lines 13-16, PREFIXED_ID lines 29-32).
//
// The `CorruptRecordRef.id` member (`with = id_as_base58_string`,
// `query_result.rs` lines 98-109) is NOT the strict visitor: its Rust
// implementation calls `String::deserialize(deserializer)` + `RecordId::
// from_str`, and serde's String visitor (cached serde_core `de/impls.rs`
// 585-627) accepts BOTH `visit_str` and UTF-8 `visit_bytes` — rmp-serde 1.3.1
// (`src/decode.rs` 592-605) deserializes a MessagePack bin into `visit_bytes`
// for `deserialize_string`. So that member also accepts a bin payload of the
// canonical base58 ASCII (re-encoded canonically as a string, exactly what
// Rust's `collect_str` writes back), while `record_id_string` /
// `record_id_string::option` stay str-only (the Rust oracle strict rejection
// is explicit at record_id_string_tests.rs lines 165-178).
const BASE58_RECORD_ID_BYTES = 16;
const BASE58_ALPHABET = '123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz';

/** Canonical base58btc encoding of exactly 16 bytes (base58btc, one '1' per
 * leading zero byte). */
function base58Encode16(bytes: Uint8Array): string {
  let rest = 0n;
  for (const byte of bytes) rest = (rest << 8n) | BigInt(byte);
  let digits: number[] = [];
  while (rest > 0n) {
    digits.unshift(Number(rest % 58n));
    rest /= 58n;
  }
  let zeros = 0;
  while (zeros < bytes.length && bytes[zeros] === 0) zeros += 1;
  return '1'.repeat(zeros) + digits.map((digit) => BASE58_ALPHABET[digit]).join('');
}

/** The largest canonical base58 text of 16 bytes: 2^128 - 1 encodes to 22
 * characters (128 * log(2) / log(58) = 21.85 → 22); the leading-'1' form of
 * the all-zero id is only 16. Anything longer is impossible, so it is
 * rejected BEFORE any bigint accumulation. Declared before
 * `base58DecodeCanonical16` so the length guard at the top of that function
 * can reference it. */
const BASE58_16_MAX_CHARS = 22;

/** Strict canonical base58 decode to EXACTLY `BASE58_RECORD_ID_BYTES` bytes:
 * every rejection is the Rust adapter's `custom` error, the `decode` class. */
export function base58DecodeCanonical16(text: string): Uint8Array {
  if (text.length > BASE58_16_MAX_CHARS) {
    throw new WireStrictError('decode', `record id text is longer than the ${BASE58_16_MAX_CHARS}-character maximum of a 16-byte base58 id`);
  }
  let zeros = 0;
  while (zeros < text.length && text[zeros] === '1') zeros += 1;
  let rest = 0n;
  for (const character of text) {
    const digit = BASE58_ALPHABET.indexOf(character);
    if (digit < 0) {
      throw new WireStrictError('decode', `record id text is not canonical base58 (character "${character}")`);
    }
    rest = rest * 58n + BigInt(digit);
  }
  const body: number[] = [];
  while (rest > 0n) {
    body.unshift(Number(rest % 256n));
    rest /= 256n;
  }
  if (zeros + body.length !== BASE58_RECORD_ID_BYTES) {
    throw new WireStrictError('decode', `record id text must decode to exactly ${BASE58_RECORD_ID_BYTES} bytes, got ${zeros + body.length}`);
  }
  const out = new Uint8Array(BASE58_RECORD_ID_BYTES);
  out.set(body, zeros);
  // The Rust canonical check (`record_id_string.rs` line 72): the text must
  // be EXACTLY the canonical re-encoding of the decoded bytes.
  if (base58Encode16(out) !== text) {
    throw new WireStrictError('decode', 'record id text is not the canonical base58 form of its bytes');
  }
  return out;
}

/** Read one base58 `RecordId` member: a strict str (never bin — the reader
 * only accepts the value where `readStr` does), canonical-checked. */
function readBase58RecordId(reader: StrictReader): string {
  const text = reader.readStr();
  base58DecodeCanonical16(text);
  return text;
}

/**
 * Round C4f: `CorruptRecordRef.id` (`with = id_as_base58_string`) — serde
 * `String` deserialization, NOT the strict `record_id_string` visitor, so a
 * MessagePack BIN payload of valid UTF-8 canonical base58 text is accepted
 * (rmp-serde routes it to the String visitor's `visit_bytes`). Everything
 * else keeps the strict facts: a str payload, canonical and 16-byte; any
 * other marker (or malformed UTF-8 / non-canonical text in the bin) is the
 * `decode` class. Rust serializes through `collect_str`, so the named form
 * is always the canonical string — matching the strict member's write rule.
 */
function isIdAsBase58String(field: RootStructField): boolean {
  return field.serde.some(([name, value]) => name === 'with' && value === 'id_as_base58_string');
}

/**
 * Round C4f: an ordinary serde `String` member (the plain `String::deserialize`
 * path — e.g. `CorruptRecordRef.table`, `query_result.rs` lines 98-109). The
 * cached serde String visitor accepts BOTH `visit_str` and UTF-8 `visit_bytes`,
 * and rmp-serde routes a MessagePack bin into `visit_bytes` for
 * `deserialize_string`, so a bin payload of valid UTF-8 text is accepted and
 * decodes to the same string. A str reads through the strict reader as before;
 * malformed UTF-8 in the bin (or any other marker) is the `decode` class. The
 * BOM is preserved (`ignoreBOM: true` — a leading U+FEFF is member text, not a
 * byte-order mark to strip, matching Rust's `String::from_utf8`). Rust
 * serializes a `String` through its own string visitor, so the canonical write
 * is always the msgpack STRING — the write half keeps `writer.writeStr`.
 */
function readStringField(reader: StrictReader, field: RootStructField): string {
  const marker = reader.peekByte();
  const isStr = marker !== undefined && ((marker >= 0xa0 && marker <= 0xbf) || marker === 0xd9 || marker === 0xda || marker === 0xdb);
  const isBin = marker === 0xc4 || marker === 0xc5 || marker === 0xc6;
  if (!isStr && !isBin) {
    // Neither visit_str nor visit_bytes: the serde String visitor's
    // invalid-type error — the `decode` class (never `reader.readStr`'s path,
    // which would give the same class but for the wrong reason).
    throw new WireStrictError('decode', `field "${field.wire}" requires a string or a UTF-8 bin, got marker ${marker === undefined ? 'end of input' : '0x' + marker.toString(16)}`);
  }
  if (isStr) {
    return reader.readStr();
  }
  const raw = reader.readBin();
  try {
    // The serde String visitor only accepts UTF-8 `visit_bytes` payloads
    // (serde_core `de/impls.rs` 585-627): malformed UTF-8 is the `decode` class.
    return new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(raw);
  } catch {
    throw new WireStrictError('decode', `field "${field.wire}" bin payload is not valid UTF-8`);
  }
}

function readBase58RecordIdAsString(reader: StrictReader): string {
  const marker = reader.peekByte();
  const isStr = marker !== undefined && ((marker >= 0xa0 && marker <= 0xbf) || marker === 0xd9 || marker === 0xda || marker === 0xdb);
  const isBin = marker === 0xc4 || marker === 0xc5 || marker === 0xc6;
  if (!isStr && !isBin) {
    // Neither visit_str nor visit_bytes: the serde String visitor's
    // invalid-type error — the `decode` class (never `reader.readStr`'s path,
    // which would give the same class but for the wrong reason).
    throw new WireStrictError('decode', `record id member requires a string or a UTF-8 bin, got marker ${marker === undefined ? 'end of input' : '0x' + marker.toString(16)}`);
  }
  if (isStr) {
    const text = reader.readStr();
    base58DecodeCanonical16(text);
    return text;
  }
  const raw = reader.readBin();
  let text: string;
  try {
    // The serde String visitor only accepts UTF-8 `visit_bytes` payloads
    // (serde_core `de/impls.rs` 585-627): malformed UTF-8 is the `decode` class.
    text = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(raw);
  } catch {
    throw new WireStrictError('decode', 'record id bin payload is not valid UTF-8');
  }
  base58DecodeCanonical16(text);
  return text;
}

/** Write one base58 `RecordId` member: the named-form value is the canonical
 * base58 string; the same canonical check as the read side (the accept
 * vectors are canonical by construction). */
function writeBase58RecordId(field: RootStructField, raw: unknown): string {
  if (typeof raw !== 'string') {
    throw new TypeError(`struct field "${field.wire}" requires a canonical base58 record-id string`);
  }
  requireWellFormedString(raw, field.wire);
  base58DecodeCanonical16(raw);
  return raw;
}
const MAX_SAFE_BIGINT = BigInt(Number.MAX_SAFE_INTEGER);

/** Declared integer ranges, as bigint bounds (decode-side range parity). */
const INT_BOUNDS: Readonly<Record<string, readonly [bigint, bigint]>> = Object.freeze({
  u8: [0n, 0xffn],
  u16: [0n, 0xffffn],
  u32: [0n, 0xffff_ffffn],
  u64: [0n, 0xffff_ffff_ffff_ffffn],
  i8: [-0x80n, 0x7fn],
  i16: [-0x8000n, 0x7fffn],
  i32: [-0x8000_0000n, 0x7fff_ffffn],
  i64: [-0x8000_0000_0000_0000n, 0x7fff_ffff_ffff_ffffn],
});

/** Narrow an integer to `number` when it fits the safe range, else `bigint`.
 * Exported for the hand-written adapters (round C4e `FilterValue::Int` uses
 * the same number-or-bigint semantics as the generated tables). */
export function normalizeInt(value: bigint): number | bigint {
  return value <= MAX_SAFE_BIGINT && value >= -MAX_SAFE_BIGINT ? Number(value) : value;
}

/** One typed terminal value read: no coercion, every mismatch is `decode`. */
export function readTerminalValue(reader: StrictReader, field: RootStructField): unknown {
  if (field.type === 'bool') {
    return reader.readBool();
  }
  if (field.type === 'string') {
    return readStringField(reader, field);
  }
  if (field.type === 'bytes') {
    return reader.readBin();
  }
  if (field.type === 'f64') {
    // Round C4c-1: the float64 marker only, exactly what the strict reader's
    // `readF64` accepts (pinned by the NumDto/SelectExprValue Float goldens
    // of `converted/read_side/untagged/`).
    return reader.readF64();
  }
  if (field.type === 'string-array') {
    const count = reader.readArrayHeader();
    if (field.len !== undefined && count !== field.len) {
      // serde's `[String; N]` derive rejects a wrong element count as an
      // invalid-length error — the `decode` class.
      throw new WireStrictError('decode', `field "${field.wire}" must carry exactly ${field.len} strings, got ${count}`);
    }
    const items: string[] = [];
    for (let i = 0; i < count; i += 1) {
      items.push(reader.readStr());
    }
    return items;
  }
  if (field.type === 'u64-array') {
    // Round numeric-fkts20: the `IdPath` grammar (field_path.rs): a NONEMPTY
    // array of NONZERO unsigned field ids. A string/bytes element is refused
    // by `readU64` (the `decode` class), an empty array and a zero segment by
    // the exact checks below.
    const count = reader.readArrayHeader();
    if (count === 0) {
      throw new WireStrictError('decode', `field "${field.wire}": field path must not be empty`);
    }
    const items: Array<number | bigint> = [];
    for (let i = 0; i < count; i += 1) {
      const segment = reader.readU64();
      if (segment === 0n) {
        throw new WireStrictError('decode', `field "${field.wire}": field id must be nonzero`);
      }
      items.push(normalizeInt(segment));
    }
    return items;
  }
  if (field.type === 'u64-string') {
    // Round grammar: the pinned `Vec<(u64, String)>` tuple-pair element
    // (`converted/batch_side/small_ops/interner_delta_tests.rs` ONE_ENTRY
    // line 9: a msgpack array of 2-element arrays). A pair of the wrong
    // length is the `decode` class (oracle line 91: a 1-element pair).
    const count = reader.readArrayHeader();
    if (count !== 2) {
      throw new WireStrictError('decode', `field "${field.wire}" tuple pair must carry exactly 2 elements, got ${count}`);
    }
    const value = reader.readU64();
    if (value < 0n || value > 0xffff_ffff_ffff_ffffn) {
      throw new WireStrictError('decode', `field "${field.wire}" value ${value} out of range for u64`);
    }
    return [normalizeInt(value), reader.readStr()];
  }
  if (field.type === 'byte-array') {
    // Round C4d: a msgpack ARRAY of N unsigned 0..255 integers (see the
    // type doc). serde's `[u8; N]` derive rejects a wrong element count as
    // an invalid-length error and an out-of-range byte as an invalid-value
    // error — both the `decode` class.
    if (field.len === undefined) {
      throw new TypeError(`field "${field.wire}" is a byte-array without a pinned length`);
    }
    const count = reader.readArrayHeader();
    if (count !== field.len) {
      throw new WireStrictError('decode', `field "${field.wire}" must carry exactly ${field.len} bytes, got ${count}`);
    }
    const out = new Uint8Array(field.len);
    for (let i = 0; i < field.len; i += 1) {
      const byte = reader.readU64();
      if (byte < 0n || byte > 0xffn) {
        throw new WireStrictError('decode', `field "${field.wire}" byte ${i} out of the unsigned byte range`);
      }
      out[i] = Number(byte);
    }
    return out;
  }
  if (field.type === 'bin16') {
    // Round numeric-fkts16d: the fixed BIN16 header `0xc4 0x10` + exactly 16
    // bytes; a wider bin marker (bin16/bin32 header) or a wrong payload length
    // is the Rust decoder's `custom` error — the `decode` class (the module
    // doc of interner_ops.rs refuses noncanonical widths).
    const marker = reader.peekByte();
    if (marker !== 0xc4) {
      throw new WireStrictError('decode', `field "${field.wire}" requires the fixed bin16 header 0xc4 0x10, got marker ${marker === undefined ? 'end of input' : '0x' + marker.toString(16)}`);
    }
    const raw = reader.readBin();
    if (raw.length !== 16) {
      throw new WireStrictError('decode', `field "${field.wire}" must carry exactly 16 bytes, got ${raw.length}`);
    }
    return raw;
  }
  if (field.type === 'record-id-base58') {
    // Round C4f: a strict msgpack STRING of the canonical base58 text (see
    // the block comment above); every other marker `readStr` rejects, and a
    // non-canonical / wrong-length text is the `decode` class. The one
    // member with the `id_as_base58_string` adapter (`CorruptRecordRef.id`,
    // a plain serde `String` read) ALSO accepts a UTF-8 bin of the same
    // canonical text.
    return isIdAsBase58String(field) ? readBase58RecordIdAsString(reader) : readBase58RecordId(reader);
  }
  const bounds = INT_BOUNDS[field.type];
  if (bounds === undefined) {
    throw new TypeError(`root codec slice does not support field type ${String(field.type)}`);
  }
  const [min, max] = bounds;
  const value = field.type.startsWith('u') ? reader.readU64() : reader.readI64();
  if (value < min || value > max) {
    throw new WireStrictError('decode', `field "${field.wire}" value ${value} out of range for ${field.type}`);
  }
  return normalizeInt(value);
}

// A lone UTF-16 surrogate would be silently replaced by U+FFFD in the UTF-8
// encoding: reject it instead (the strict reader rejects malformed UTF-8).
const LONE_SURROGATE = /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/;

function requireWellFormedString(value: string, wire: string): void {
  if (LONE_SURROGATE.test(value)) {
    throw new TypeError(`struct field "${wire}" must be a well-formed string (no lone surrogate)`);
  }
}

export function writeTerminalValue(writer: WireWriter, field: RootStructField, raw: unknown): void {
  switch (field.type) {
    case 'bool':
      if (typeof raw !== 'boolean') {
        throw new TypeError(`struct field "${field.wire}" requires an exact boolean`);
      }
      writer.writeBool(raw);
      return;
    case 'string':
      if (typeof raw !== 'string') {
        throw new TypeError(`struct field "${field.wire}" requires a string`);
      }
      requireWellFormedString(raw, field.wire);
      writer.writeStr(raw);
      return;
    case 'bytes':
      if (!(raw instanceof Uint8Array)) {
        throw new TypeError(`struct field "${field.wire}" requires a Uint8Array`);
      }
      writer.writeBin(raw);
      return;
    case 'string-array': {
      if (!Array.isArray(raw) || raw.some((item) => typeof item !== 'string')) {
        throw new TypeError(`struct field "${field.wire}" requires an array of strings`);
      }
      if (field.len !== undefined && raw.length !== field.len) {
        throw new TypeError(`struct field "${field.wire}" requires exactly ${field.len} strings`);
      }
      writer.writeArrayHeader(raw.length);
      for (const item of raw) {
        requireWellFormedString(item, field.wire);
        writer.writeStr(item);
      }
      return;
    }
    case 'u64-array': {
      // Round numeric-fkts20: the write half of the `IdPath` grammar
      // (field_path.rs) — a NONEMPTY array of NONZERO unsigned field ids.
      if (!Array.isArray(raw) || raw.length === 0) {
        throw new TypeError(`struct field "${field.wire}" requires a nonempty array of unsigned field ids`);
      }
      writer.writeArrayHeader(raw.length);
      for (const item of raw) {
        if (typeof item !== 'number' && typeof item !== 'bigint') {
          throw new TypeError(`struct field "${field.wire}" requires unsigned field-id integers`);
        }
        if (item <= 0) {
          throw new WireStrictError('decode', `struct field "${field.wire}": field id must be nonzero`);
        }
        writeScalar(writer, 'u64', item);
      }
      return;
    }
    case 'u64-string': {
      // Round grammar: the pinned `Vec<(u64, String)>` tuple-pair element —
      // exactly one `[bigint-or-number, string]` pair per entry (oracle
      // ONE_ENTRY, interner_delta_tests.rs line 9).
      if (!Array.isArray(raw) || raw.length !== 2 || typeof raw[1] !== 'string') {
        throw new TypeError(`struct field "${field.wire}" requires a [bigint-or-number, string] pair`);
      }
      if (typeof raw[0] !== 'number' && typeof raw[0] !== 'bigint') {
        throw new TypeError(`struct field "${field.wire}" requires a [bigint-or-number, string] pair`);
      }
      writer.writeArrayHeader(2);
      writeScalar(writer, 'u64', raw[0]);
      requireWellFormedString(raw[1], field.wire);
      writer.writeStr(raw[1]);
      return;
    }
    case 'byte-array': {
      // Round C4d: a msgpack ARRAY of N unsigned 0..255 integers (see the
      // type doc); the pinned `len` is mandatory on the write side too.
      if (field.len === undefined) {
        throw new TypeError(`struct field "${field.wire}" is a byte-array without a pinned length`);
      }
      if (!(raw instanceof Uint8Array)) {
        throw new TypeError(`struct field "${field.wire}" requires a Uint8Array`);
      }
      if (raw.length !== field.len) {
        throw new TypeError(`struct field "${field.wire}" requires exactly ${field.len} bytes`);
      }
      writer.writeArrayHeader(field.len);
      for (const byte of raw) {
        writer.writeUnsigned(byte);
      }
      return;
    }
    case 'bin16': {
      // Round numeric-fkts16d: the canonical write is the fixed BIN16 form —
      // `writer.writeBin` of exactly 16 bytes emits `0xc4 0x10` + payload —
      // and the length is enforced before any bytes are written.
      if (!(raw instanceof Uint8Array)) {
        throw new TypeError(`struct field "${field.wire}" requires a Uint8Array`);
      }
      if (raw.length !== 16) {
        throw new TypeError(`struct field "${field.wire}" requires exactly 16 bytes`);
      }
      writer.writeBin(raw);
      return;
    }
    case 'record-id-base58': {
      // Round C4f: the canonical base58 string (see the block comment in the
      // read half); the strict canonical check runs on the write side too.
      writer.writeStr(writeBase58RecordId(field, raw));
      return;
    }
    default:
      if (typeof raw !== 'number' && typeof raw !== 'bigint') {
        throw new TypeError(`struct field "${field.wire}" requires a number or bigint`);
      }
      writeScalar(writer, field.type as ScalarType, raw);
  }
}

const UNSUPPORTED_MARKER = Symbol('unsupported-root-variant');

function unsupportedPayload(reader: StrictReader, wire: string): Record<string, unknown> {
  const marker = reader.peekByte();
  if (marker !== undefined && ((marker >= 0x90 && marker <= 0x9f) || marker === 0xdc || marker === 0xdd)) {
    reader.readStructHeader();
  }
  const count = reader.readMapHeader();
  for (let i = 0; i < count; i += 1) {
    reader.skipValue(MAX_SKIP_DEPTH, wire);
    reader.skipValue(MAX_SKIP_DEPTH, wire);
  }
  return { [UNSUPPORTED_MARKER]: wire } as Record<string, unknown>;
}

/**
 * The immutable per-root decode structures (`idToWire` and the
 * `ExternalEnumVariant` rows), built ONCE and reused by every message.
 * Keyed by the `RootName`: the call shape is one fixed module-constant
 * `(TABLE, PAYLOAD_READERS)` pair per root (`root/request.ts`,
 * `root/response.ts`), so the root name uniquely identifies the pair and a
 * `WeakMap` keyed by the table object would add nothing. Each entry is
 * created once and never mutated afterwards (JS is single-threaded; no
 * per-call state — reader, depth, error decision — lives here).
 */
interface RootDecodeTables {
  readonly variants: readonly ExternalEnumVariant<Record<string, unknown>>[];
  readonly idToWire: ReadonlyMap<number, string>;
}

const ROOT_DECODE_TABLES = new Map<RootName, RootDecodeTables>();

function rootDecodeTables(
  root: RootName,
  table: RootVariantTable,
  payloadReaders: RootPayloadReaders,
): RootDecodeTables {
  const cached = ROOT_DECODE_TABLES.get(root);
  if (cached !== undefined) {
    return cached;
  }
  const idToWire = new Map<number, string>();
  const variants: ExternalEnumVariant<Record<string, unknown>>[] = [];
  for (const [wire, entry] of Object.entries(table)) {
    idToWire.set(entry.id, wire);
    if (entry.unit) {
      variants.push({ id: entry.id, unit: true });
      continue;
    }
    const payload = payloadReaders[wire];
    if (payload === undefined) {
      variants.push({
        id: entry.id,
        unit: false,
        readPayload: (reader) => unsupportedPayload(reader, wire),
      });
      continue;
    }
    variants.push({ id: entry.id, unit: false, readPayload: payload });
  }
  const built: RootDecodeTables = { variants: Object.freeze(variants), idToWire };
  ROOT_DECODE_TABLES.set(root, built);
  return built;
}

export function decodeRootValue(
  root: RootName,
  table: RootVariantTable,
  payloadReaders: RootPayloadReaders,
  tag: string,
  bytes: Uint8Array,
): Record<string, unknown> {
  const cached = rootDecodeTables(root, table, payloadReaders);
  const reader = new StrictReader(bytes);
  const decoded = readExternalEnum(reader, cached.variants, root);
  reader.finish();
  const wire = cached.idToWire.get(decoded.id);
  if (wire === undefined) {
    throw new WireStrictError('invalid-identifier', 'no wire variant owns this identifier');
  }
  const value = decoded.value as Record<string, unknown> | undefined;
  if (value !== undefined && UNSUPPORTED_MARKER in value) {
    throw new UnsupportedRootVariantError(root, wire);
  }
  return { [tag]: wire, ...(value ?? {}) };
}

export function encodeRootValue(
  root: RootName,
  table: RootVariantTable,
  payloadEncoders: RootPayloadEncoders,
  tag: string,
  value: Record<string, unknown>,
): Uint8Array {
  if (typeof value !== 'object' || value === null) {
    throw new TypeError(`${root} named-form value must be an object`);
  }
  const name = value[tag];
  if (typeof name !== 'string') {
    throw new TypeError(`${root} named-form value must carry the "${tag}" tag as a string`);
  }
  const entry = table[name];
  if (entry === undefined) {
    throw new UnsupportedRootVariantError(root, name);
  }
  const writer = new WireWriter();
  if (entry.unit) {
    if (Object.keys(value).length !== 1) {
      throw new WireStrictError('invalid-shape', `unit variant "${name}" carries no payload fields`);
    }
    writer.writeUnsigned(entry.id);
    return writer.finish();
  }
  const encodePayload = payloadEncoders[name];
  if (encodePayload === undefined) {
    throw new UnsupportedRootVariantError(root, name);
  }
  writer.writeMapHeader(1);
  writer.writeUnsigned(entry.id);
  const payload: Record<string, unknown> = { ...value };
  delete payload[tag];
  encodePayload(writer, payload);
  return writer.finish();
}

/** Rust `validate_select_items` (`read/core/select.rs` 421-443): `All`
 * must stand alone and every other item's alias must equal its ordinal. */
export function validateSelectValue(value: Record<string, unknown>): void {
  const items = value['items'];
  if (!Array.isArray(items)) throw new WireStrictError('decode', 'Select items must be an array');
  if (items.some((item) => item === 'all')) {
    if (items.length !== 1) {
      throw new WireStrictError('decode', 'Select All cannot be combined with other select items');
    }
    return;
  }
  for (let ordinal = 0; ordinal < items.length; ordinal += 1) {
    const item = items[ordinal];
    const alias = typeof item === 'object' && item !== null ? (item as Record<string, unknown>)['alias'] : undefined;
    const matches = typeof alias === 'bigint'
      ? alias === BigInt(ordinal)
      : typeof alias === 'number' && Number.isInteger(alias) && alias === ordinal;
    if (!matches) {
      throw new WireStrictError('decode', 'Select item alias must equal its declaration-order ordinal');
    }
  }
}

/** The `DVal(Call)` extension checks of `QueryResultValue::decode` (`read/core/
 * results/query_result.rs` 205-215): ext tag 1 (executable) is refused and
 * ext tag 2 must be the canonical `(u64, FieldId)` tuple. The raw map/key
 * shapes keep the `RawQueryResultValueVisitor` rules. */
export function validateQueryResultValueTree(value: WireValue): void {
  if (Array.isArray(value)) {
    for (const item of value) validateQueryResultValueTree(item as WireValue);
    return;
  }
  if (typeof value !== 'object' || value === null || value instanceof Uint8Array) return;
  const record = value as unknown as Record<string, unknown>;
  if ('extType' in record) {
    const extType = record['extType'] as number;
    if (extType === 1) {
      throw new WireStrictError('decode', 'QueryResult value: executable DVal is not valid in a row result value');
    }
    if (extType !== 2) {
      throw new WireStrictError('decode', `QueryResult value: unexpected DVal extension tag ${extType}`);
    }
    const data = record['data'] as Uint8Array;
    const inner = new StrictReader(data);
    if (inner.readArrayHeader() !== 2) {
      throw new WireStrictError('decode', 'QueryResult value: reflective key payload must be a [scope, field] pair');
    }
    const scope = inner.readU64();
    const field = inner.readU64();
    inner.finish();
    if (field === 0n) throw new WireStrictError('decode', 'QueryResult value: reflective key field id must be nonzero');
    const canonical = new WireWriter();
    canonical.writeArrayHeader(2);
    canonical.writeUnsigned(scope);
    canonical.writeUnsigned(field);
    const bytes = canonical.finish();
    if (bytes.length !== data.length || bytes.some((byte, i) => byte !== data[i])) {
      throw new WireStrictError('decode', 'QueryResult value: reflective key payload is not canonically encoded');
    }
    return;
  }
  if (Array.isArray(record['entries'])) {
    for (const entry of record['entries'] as { value: WireValue }[]) validateQueryResultValueTree(entry.value);
  }
}
