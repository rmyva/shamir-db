/**
 * The `RecordId` adapter (round C4c-2 item 2, continuation decision): the
 * `record_id_wire` codec of `crates/query/shamir-query-types/src/wire/
 * db_message.rs` lines 390-420 — the fixed 16-byte MessagePack `bin` form of
 * `shamir-types`' hand-written `RecordId` newtype, used ONLY at the
 * `get_record` request site (`db_message.rs` lines 375-387).
 *
 * Wire rule (`serde_bytes::ByteArray<16>`'s visitor,
 * `serde_bytes-0.11.19/src/bytearray.rs` lines 197-236, reached via
 * `deserialize_bytes` — strict_ids.rs:255-256 forwards it unchanged):
 * - encode: the 16 bytes as msgpack `bin` (the `serde_bytes::ByteArray<16>`
 *   serialize of db_message.rs lines 409-411; the canonical writer emits
 *   bin8, `c4 10`); the adapter emits ONLY bin on encode;
 * - decode: THREE accepted forms, each exactly 16 bytes:
 *   1. a `bin` value of exactly 16 bytes (`visit_bytes`, bytearray.rs
 *      lines 212-221);
 *   2. a string whose 16-byte PAYLOAD is taken raw — UTF-8 valid or not:
 *      `rmp-serde` `read_str_data` (decode.rs:347-375) falls back to
 *      `visit_bytes` when the payload is not valid UTF-8, and `visit_str`
 *      (bytearray.rs 223-228) forwards `v.as_bytes()` when it is;
 *   3. an array of exactly 16 u8 elements (`visit_seq`, bytearray.rs
 *      lines 197-210) — each element goes through serde's u8 visitor, which
 *      accepts unsigned markers, and signed markers with a value in
 *      0..=255; a negative or >255 value, or a non-integer element, is a
 *      serde error.
 *   Any other length (15, 17, …) and any other value — int, nil, bool,
 *   float, map, ext — is a typed decode error (`invalid_length`/
 *   `invalid_type` from the visitor; nothing in `entry.rs` maps those
 *   messages, so the error keeps the `decode` class, `entry.rs` lines
 *   80-100 fall-through).
 *
 * The base58 string sites (`CorruptRecordRef`, `InsertedRecord`) are
 * DIFFERENT wire forms and are NOT owned by this adapter.
 *
 * Named-form TS value: the raw 16-byte id as a `Uint8Array`.
 */

import { WireStrictError } from '../../../primitives/errors.js';
import type { StrictReader } from '../../../primitives/reader.js';
import type { WireWriter } from '../../../primitives/writer.js';
import type { WireDictAdapter } from '../../adapter.js';

/** The fixed wire width (`db_message.rs` lines 394-399). */
const RECORD_ID_BYTES = 16;

/**
 * One serde `u8` element of the `visit_seq` form (bytearray.rs lines
 * 197-210): serde's u8 visitor accepts unsigned markers and signed markers
 * whose value fits 0..=255; anything else is a serde error, i.e. `decode`.
 */
function readU8Element(reader: StrictReader): number {
  const marker = reader.peekByte();
  if (marker === undefined) {
    throw new WireStrictError('decode', 'RecordId: MessagePack input ended inside the byte array');
  }
  let value: bigint;
  if ((marker >= 0xe0 && marker <= 0xff) || (marker >= 0xd0 && marker <= 0xd3)) {
    value = reader.readI64();
    if (value < 0n) {
      throw new WireStrictError('decode', `RecordId byte array element ${value} is negative`);
    }
  } else {
    value = reader.readU64();
  }
  if (value > 255n) {
    throw new WireStrictError('decode', `RecordId byte array element ${value} does not fit u8`);
  }
  return Number(value);
}

export const RECORD_ID_ADAPTER: WireDictAdapter = {
  typeName: 'RecordId',

  read(reader, budget) {
    if (budget <= 0) {
      throw new WireStrictError('decode', 'RecordId: nested slice depth budget exceeded');
    }
    // `serde_bytes::ByteArray<16>` accepts bin (visit_bytes), any str whose
    // PAYLOAD is exactly 16 bytes (invalid UTF-8 included, via the
    // `rmp-serde` `read_str_data` visit_bytes fallback, decode.rs:347-375)
    // and 16-element u8 arrays (visit_seq, 197-210); every rejection is
    // `invalid_length`/`invalid_type`, unmapped by `entry.rs` → `decode`.
    const marker = reader.peekByte();
    if (marker === undefined) {
      throw new WireStrictError('decode', 'RecordId: MessagePack input ended early');
    }
    let bytes: Uint8Array;
    if ((marker >= 0xa0 && marker <= 0xbf) || marker === 0xd9 || marker === 0xda || marker === 0xdb) {
      // Raw payload bytes: byte LENGTH check only, never UTF-8 validation
      // (parity with the `rmp-serde` `read_str_data` visit_bytes fallback).
      bytes = reader.readStrBytes();
    } else if ((marker >= 0x90 && marker <= 0x9f) || marker === 0xdc || marker === 0xdd) {
      const count = reader.readArrayHeader();
      if (count !== RECORD_ID_BYTES) {
        throw new WireStrictError('decode', `RecordId byte array must have exactly ${RECORD_ID_BYTES} elements, got ${count}`);
      }
      const elements = new Uint8Array(RECORD_ID_BYTES);
      for (let i = 0; i < RECORD_ID_BYTES; i += 1) {
        elements[i] = readU8Element(reader);
      }
      bytes = elements;
    } else {
      bytes = reader.readBin();
    }
    if (bytes.length !== RECORD_ID_BYTES) {
      throw new WireStrictError('decode', `RecordId must decode from exactly ${RECORD_ID_BYTES} bytes, got ${bytes.length}`);
    }
    return bytes;
  },

  write(writer, value, budget) {
    if (budget <= 0) {
      throw new WireStrictError('decode', 'RecordId: nested slice depth budget exceeded');
    }
    if (!(value instanceof Uint8Array)) {
      throw new TypeError('RecordId requires a Uint8Array of exactly 16 bytes');
    }
    if (value.length !== RECORD_ID_BYTES) {
      throw new TypeError(`RecordId requires exactly ${RECORD_ID_BYTES} bytes, got ${value.length}`);
    }
    // The canonical emit is ALWAYS bin (the Rust `serialize` of
    // db_message.rs lines 409-411); the str/array decode forms are accepted
    // on read only, never emitted.
    writer.writeBin(value);
  },
};
