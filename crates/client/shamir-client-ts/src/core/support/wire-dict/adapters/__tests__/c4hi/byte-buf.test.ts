/**
 * Round C4hi item 3: the `ByteBuf` adapter — the external `serde_bytes`
 * 0.11.19 `ByteBuf` type, whose wire form is the RAW MessagePack `bin`
 * frame (no keys), pinned by the exact golden literals of the converted
 * oracle
 * `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/
 * batch_side/small_ops/byte_buf_tests.rs`: `BIN8_TWO` (line 14:
 * `c4 02 0a 0b`), the empty frame (lines 27-30), the bin8/bin16 boundary
 * grid (lines 31-52), the shared-JSON pin (lines 56-72) and the reject
 * classes (lines 75-89). Validated against the actual Rust decode/
 * re-encode in CI (the Rust `vector_tests.rs` scalar arm).
 */

import { describe, expect, it } from 'vitest';

import { BYTE_BUF_ADAPTER } from '../../impl/c4hi/byte-buf.js';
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

function decode(hex: string, budget = 4): unknown {
  const reader = new StrictReader(bytesOf(hex));
  const value = BYTE_BUF_ADAPTER.read(reader, budget);
  reader.finish();
  return value;
}

describe('ByteBuf adapter (round C4hi item 3)', () => {
  it('is registered closed under its generated SLICE_ADAPTERS name', () => {
    expect(getAdapter('ByteBuf')).toBe(BYTE_BUF_ADAPTER);
    expect(BYTE_BUF_ADAPTER.typeName).toBe('ByteBuf');
    expect(SLICE_CODEC.owns('ByteBuf')).toBe(true);
  });

  it('round trips the BIN8_TWO oracle golden byte for byte (lines 14, 23-26)', () => {
    // Recount (4 bytes): c4 bin8 marker + 02 length + two payload bytes
    // 0a 0b; second recount: 8 hex digits, even. The shared JSON vector
    // `bytebuf-bin8-len2` pins the same bytes (oracle lines 56-72).
    const writer = new WireWriter();
    BYTE_BUF_ADAPTER.write(writer, new Uint8Array([0x0a, 0x0b]), 4);
    expect(hexOf(writer.finish())).toBe('c4020a0b');
    expect(decode('c4020a0b')).toEqual(new Uint8Array([0x0a, 0x0b]));
  });

  it('round trips the empty bin and the bin8/bin16 boundary grid (lines 27-52)', () => {
    // Empty frame `c4 00` (oracle lines 27-30): 2 bytes, recount 4 hex
    // digits, even.
    const empty = new WireWriter();
    BYTE_BUF_ADAPTER.write(empty, new Uint8Array([]), 4);
    expect(hexOf(empty.finish())).toBe('c400');
    expect(decode('c400')).toEqual(new Uint8Array([]));
    // 255 bytes stay bin8: `c4 ff` + 255 x a5 (oracle lines 34-39).
    const b255 = new Uint8Array(255).fill(0xa5);
    const w255 = new WireWriter();
    BYTE_BUF_ADAPTER.write(w255, b255, 4);
    const hex255 = hexOf(w255.finish());
    expect(hex255.length).toBe(514); // 2 header + 255 payload bytes = 257 bytes; second recount: 257 * 2 = 514 hex digits, even
    expect(hex255.startsWith('c4ff')).toBe(true);
    expect(decode(hex255)).toEqual(b255);
    // 256 bytes become bin16: `c5 01 00` + 256 x a5 (oracle lines 40-45).
    const b256 = new Uint8Array(256).fill(0xa5);
    const w256 = new WireWriter();
    BYTE_BUF_ADAPTER.write(w256, b256, 4);
    const hex256 = hexOf(w256.finish());
    expect(hex256.length).toBe(518); // 3 header + 256 payload bytes = 259 bytes; second recount: 259 * 2 = 518 hex digits, even
    expect(hex256.startsWith('c50100')).toBe(true);
    expect(decode(hex256)).toEqual(b256);
    // A hand-written bin16 frame of 255 bytes re-encodes to the canonical
    // bin8 form (oracle lines 46-52): c5 00 ff + 255 payload bytes.
    // Recount: 3 + 255 = 258 bytes; second recount: 516 hex digits, even.
    const bin16Hex = 'c500ff' + 'a5'.repeat(255);
    expect(bin16Hex.length).toBe(516);
    const decoded255 = decode(bin16Hex);
    expect(decoded255).toEqual(b255);
    const recanonical = new WireWriter();
    BYTE_BUF_ADAPTER.write(recanonical, decoded255 as Uint8Array, 4);
    expect(hexOf(recanonical.finish())).toBe(hex255); // the canonical bin8 form
  });

  it('rejects a map, a scalar and trailing bytes with the decode class (lines 75-89)', () => {
    // A map where bin bytes are expected -> decode (oracle line 84).
    expectRejected('810000', 'decode');
    // A scalar where bin bytes are expected -> decode (oracle line 88).
    expectRejected('01', 'decode');
    // Trailing bytes after a full bin frame -> decode at finish
    // (oracle line 86: `c4 02 0a 0b ff`).
    expect(() => {
      const reader = new StrictReader(bytesOf('c4020a0bff'));
      BYTE_BUF_ADAPTER.read(reader, 4);
      reader.finish();
    }).toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('rejects a non-Uint8Array named-form value on encode', () => {
    const writer = new WireWriter();
    expect(() => BYTE_BUF_ADAPTER.write(writer, 'nope', 4)).toThrowError(TypeError);
  });

  it('honours the handed-on depth budget on both sides', () => {
    expect(() => BYTE_BUF_ADAPTER.read(new StrictReader(bytesOf('c400')), 0))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
    const writer = new WireWriter();
    expect(() => BYTE_BUF_ADAPTER.write(writer, new Uint8Array([1]), 0))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
  });
});

/** Assert a hex frame is rejected with exactly the given error class. */
function expectRejected(hex: string, kind: WireStrictError['kind']): void {
  try {
    decode(hex);
    expect.unreachable(`${hex} must be rejected`);
  } catch (error) {
    expect(error).toBeInstanceOf(WireStrictError);
    expect((error as WireStrictError).kind).toBe(kind);
  }
}
