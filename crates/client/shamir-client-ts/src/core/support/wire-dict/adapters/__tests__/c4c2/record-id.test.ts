/**
 * Round C4c-2 item 2 (continuation): the `RecordId` adapter — the
 * `record_id_wire` fixed 16-byte bin form of
 * `crates/query/shamir-query-types/src/wire/db_message.rs` lines 390-420,
 * exercised at the `get_record` site by the Rust sample
 * `RecordId([7u8; 16])` (`converted/roots_side/request_tests.rs` lines
 * 315-322). The exact literals here are hand-derived from those sources and
 * validated against the actual Rust decode/re-encode in CI.
 */

import { describe, expect, it } from 'vitest';

import { RECORD_ID_ADAPTER } from '../../impl/c4c2/record-id.js';
import { getAdapter } from '../../registry.js';
import { WireStrictError } from '../../../primitives/errors.js';
import { StrictReader } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';
import { SLICE_CODEC } from '../../../root/nested.js';

function bytesOf(hex: string): Uint8Array {
  expect(hex.length % 2).toBe(0);
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i += 1) {
    out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');
}

/** Decode `hex`, assert it equals the SEVENS id, and assert it re-encodes canonically to bin8. */
function expectCanonical(hex: string): void {
  const decoded = RECORD_ID_ADAPTER.read(new StrictReader(bytesOf(hex)), 1) as Uint8Array;
  expect(decoded).toEqual(bytesOf(SEVENS));
  const writer = new WireWriter();
  RECORD_ID_ADAPTER.write(writer, decoded, 1);
  expect(hexOf(writer.finish())).toBe(`c410${SEVENS}`);
}

/** The id bytes `07` x 16 of the Rust GetRecord sample (request_tests.rs line 322). */
const SEVENS = '07'.repeat(16);

function expectDecode(hex: string): void {
  try {
    RECORD_ID_ADAPTER.read(new StrictReader(bytesOf(hex)), 1);
    expect.unreachable(`${hex} must be rejected`);
  } catch (error) {
    expect(error).toBeInstanceOf(WireStrictError);
    expect((error as WireStrictError).kind).toBe('decode');
  }
}

describe('RecordId adapter (round C4c-2 item 2)', () => {
  it('is registered closed under its generated SLICE_ADAPTERS name', () => {
    expect(getAdapter('RecordId')).toBe(RECORD_ID_ADAPTER);
    expect(RECORD_ID_ADAPTER.typeName).toBe('RecordId');
    expect(SLICE_CODEC.owns('RecordId')).toBe(true);
  });

  it('accepts the exact 16-byte bin8 form and re-encodes it canonically', () => {
    // Recount: c4 10 + 16 id bytes = 18 bytes (36 hex chars).
    const hex = `c410${SEVENS}`;
    expect(hex.length).toBe(36);
    const bytes = bytesOf(hex);
    expect(bytes.length).toBe(18);
    const decoded = RECORD_ID_ADAPTER.read(new StrictReader(bytes), 1) as Uint8Array;
    expect(decoded).toEqual(bytesOf(SEVENS));
    const writer = new WireWriter();
    RECORD_ID_ADAPTER.write(writer, decoded, 1);
    expect(hexOf(writer.finish())).toBe(hex);
  });

  it('accepts the wider bin16 form on decode (the Rust visitor accepts any bin width)', () => {
    // Recount: c5 00 10 + 16 id bytes = 19 bytes (38 hex chars).
    const hex = `c50010${SEVENS}`;
    expect(hex.length).toBe(38);
    expectCanonical(hex);
  });

  it('rejects wrong bin lengths with the decode class', () => {
    expectDecode(`c40f${'07'.repeat(15)}`); // 15-byte bin
    expectDecode(`c411${'07'.repeat(17)}`); // 17-byte bin
    expectDecode('c400'); // empty bin
  });

  it('rejects every remaining value shape (int, nil, bool, float, map, truncation) with the decode class', () => {
    expectDecode('01'); // integer
    expectDecode('a57573657273'); // str "users" (5-byte fixstr: wrong length)
    expectDecode('c0'); // nil
    expectDecode('c2'); // bool
    expectDecode('cb3ff0000000000000'); // float64
    expectDecode('90'); // empty array
    expectDecode('80'); // empty map
    expectDecode(''); // empty input
    expectDecode('c40a'); // bin header, payload truncated
  });

  it('accepts a 16-byte string whose UTF-8 encoding is exactly 16 bytes (visit_str)', () => {
    // serde_bytes ByteArray visitor `visit_str` (bytearray.rs:223-228)
    // forwards `v.as_bytes()` to the 16-byte length check: fixstr16
    // (b0) + 16 ASCII bytes. Valid UTF-8 takes `visit_str`; invalid UTF-8
    // of the same length takes the `read_str_data` `visit_bytes` fallback
    // (tested below) — both reach the same 16-byte length check.
    const hex = `b0${SEVENS}`;
    expect(hex.length).toBe(34);
    const decoded = RECORD_ID_ADAPTER.read(new StrictReader(bytesOf(hex)), 1) as Uint8Array;
    expect(decoded).toEqual(bytesOf(SEVENS));
    // Every accepted decode form re-encodes canonically to bin8 (`c4 10`).
    const writer = new WireWriter();
    RECORD_ID_ADAPTER.write(writer, decoded, 1);
    expect(hexOf(writer.finish())).toBe(`c410${SEVENS}`);
  });

  it('accepts an invalid-UTF-8 16-byte string via the read_str_data visit_bytes fallback', () => {
    // rmp-serde `read_str_data` (decode.rs:347-375): when the str payload is
    // not valid UTF-8, it falls back to `visit_bytes`, and the ByteArray
    // visitor `visit_bytes` (bytearray.rs:212-221) applies the same 16-byte
    // length check. fixstr16 (b0) + 16 raw 0x80 bytes (continuation bytes
    // with no lead byte → invalid UTF-8).
    const raw = '80'.repeat(16);
    const hex = `b0${raw}`;
    expect(hex.length).toBe(34);
    const bytes = bytesOf(hex);
    expect(bytes.length).toBe(17);
    const decoded = RECORD_ID_ADAPTER.read(new StrictReader(bytes), 1) as Uint8Array;
    expect(decoded).toEqual(bytesOf(raw));
    const writer = new WireWriter();
    RECORD_ID_ADAPTER.write(writer, decoded, 1);
    expect(hexOf(writer.finish())).toBe(`c410${raw}`);
  });

  it('accepts 16-byte strings across every string width marker (str8/str16/str32)', () => {
    // The reader accepts fixstr (a0-bf), str8 (d9), str16 (da) and str32
    // (db); each with a 16-byte payload must decode to the 16 id bytes.
    const forms = [
      `d910${SEVENS}`, // str8: marker + u8 length 16
      `da0010${SEVENS}`, // str16: marker + u16 length 16
      `db00000010${SEVENS}`, // str32: marker + u32 length 16
    ];
    for (const hex of forms) {
      const decoded = RECORD_ID_ADAPTER.read(new StrictReader(bytesOf(hex)), 1) as Uint8Array;
      expect(decoded).toEqual(bytesOf(SEVENS));
      // Canonical re-encode is always bin8.
      const writer = new WireWriter();
      RECORD_ID_ADAPTER.write(writer, decoded, 1);
      expect(hexOf(writer.finish())).toBe(`c410${SEVENS}`);
    }
  });

  it('accepts an 8-character non-ASCII fixstr whose UTF-8 encoding is 16 bytes (byte length, not char count)', () => {
    // `é` is 2 UTF-8 bytes (c3a9): 8 characters = 16 bytes, so the Rust
    // `visit_str` (serde_bytes bytearray.rs:223-228) forwards the BYTE
    // length `v.as_bytes().len()` to the 16-byte check — a character-count
    // implementation (8 != 16) would reject this.
    const hex = `b0${'c3a9'.repeat(8)}`;
    // Recount: one fixstr marker (b0) + 8 x 2-byte chars = 17 bytes,
    // 34 hex digits.
    expect(hex.length).toBe(34);
    const bytes = bytesOf(hex);
    expect(bytes.length).toBe(17);
    const decoded = RECORD_ID_ADAPTER.read(new StrictReader(bytes), 1) as Uint8Array;
    expect(decoded).toEqual(bytesOf('c3a9'.repeat(8)));
    const writer = new WireWriter();
    RECORD_ID_ADAPTER.write(writer, decoded, 1);
    // The decoded bytes are the 16 UTF-8 bytes, re-emitted as bin8.
    expect(hexOf(writer.finish())).toBe(`c410${'c3a9'.repeat(8)}`);
  });

  it('accepts a 16-element array of u8 (visit_seq)', () => {
    // serde_bytes ByteArray visitor `visit_seq` (bytearray.rs:197-210):
    // array16 (dc 0010) + 16 u8 elements.
    const hex = `dc0010${SEVENS}`;
    expect(hex.length).toBe(38);
    const decoded = RECORD_ID_ADAPTER.read(new StrictReader(bytesOf(hex)), 1) as Uint8Array;
    expect(decoded).toEqual(bytesOf(SEVENS));
    // serde's u8 visitor accepts signed markers with a value in 0..=255:
    // element int8 +7 (d0 07) is accepted like fixint 7 (07).
    const signed = `dc0010${'d007'.repeat(16)}`;
    const signedDecoded = RECORD_ID_ADAPTER.read(new StrictReader(bytesOf(signed)), 1) as Uint8Array;
    expect(signedDecoded).toEqual(bytesOf(SEVENS));
    const array32 = `dd00000010${SEVENS}`;
    const array32Decoded = RECORD_ID_ADAPTER.read(new StrictReader(bytesOf(array32)), 1) as Uint8Array;
    expect(array32Decoded).toEqual(bytesOf(SEVENS));
    // EVERY accepted decode form re-encodes canonically to bin8.
    expectCanonical(hex);
    expectCanonical(signed);
    expectCanonical(array32);
  });

  it('rejects wrong string lengths with the decode class', () => {
    expectDecode(`af${'07'.repeat(15)}`); // 15-byte fixstr
    expectDecode(`b1${'07'.repeat(17)}`); // 17-byte fixstr
  });

  it('rejects wrong array lengths and out-of-range elements with the decode class', () => {
    expectDecode(`dc000f${'07'.repeat(15)}`); // 15-element array
    expectDecode(`dc0011${'07'.repeat(17)}`); // 17-element array
    expectDecode(`dc0010${'cd0100'.repeat(16)}`); // element 256 (uint16): > u8::MAX
    expectDecode(`dc0010${'d0ff'.repeat(16)}`); // element int8 -1
    expectDecode(`dc0010${'a178'.repeat(16)}`); // element is a string
  });

  it('rejects writer-side values that are not exactly 16 bytes', () => {
    expect(() => RECORD_ID_ADAPTER.write(new WireWriter(), 'users', 1)).toThrowError(TypeError);
    expect(() => RECORD_ID_ADAPTER.write(new WireWriter(), bytesOf('0707'), 1)).toThrowError(TypeError);
    expect(() => RECORD_ID_ADAPTER.write(new WireWriter(), null, 1)).toThrowError(TypeError);
    const long = new Uint8Array(17);
    expect(() => RECORD_ID_ADAPTER.write(new WireWriter(), long, 1)).toThrowError(TypeError);
  });

  it('round trips through the nested slice codec dispatch', () => {
    const id = bytesOf(SEVENS);
    const writer = new WireWriter();
    SLICE_CODEC.write(writer, 'RecordId', id, 1);
    const bytes = writer.finish();
    expect(hexOf(bytes)).toBe(`c410${SEVENS}`);
    const decoded = SLICE_CODEC.read(new StrictReader(bytes), 'RecordId', 1);
    expect(decoded).toEqual(id);
  });
});
