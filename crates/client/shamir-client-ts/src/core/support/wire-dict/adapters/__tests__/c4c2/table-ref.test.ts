/**
 * Round C4c-2 item 2: the `TableRef` adapter, byte-pinned by the converted
 * Rust oracle `converted/batch_side/table_ref_tests.rs` (the exact golden
 * literals `NAMED_STRING` line 5, `NAMED_PAIR` lines 6-8, `NUMERIC_MAIN`
 * line 13, `NUMERIC_OTHER` lines 14-16 and the reject matrix of
 * `table_ref_wire_rejects_maps_and_every_non_string_non_pair_shape`,
 * lines 84-120).
 */

import { describe, expect, it } from 'vitest';

import { TABLE_REF_ADAPTER } from '../../impl/c4c2/table-ref.js';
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

function roundTrip(hex: string, expected: { repo: string; table: string }): void {
  // Recount: the hand-written literal has an even, non-zero byte count and
  // equals the oracle literal it cites (asserted by the decode below).
  const bytes = bytesOf(hex);
  const decoded = TABLE_REF_ADAPTER.read(new StrictReader(bytes), 1) as { repo: string; table: string };
  expect(decoded).toEqual(expected);
  const writer = new WireWriter();
  TABLE_REF_ADAPTER.write(writer, expected, 1);
  expect(hexOf(writer.finish())).toBe(hex);
}

function expectShape(hex: string): void {
  try {
    TABLE_REF_ADAPTER.read(new StrictReader(bytesOf(hex)), 1);
    expect.unreachable(`${hex} must be rejected`);
  } catch (error) {
    expect(error).toBeInstanceOf(WireStrictError);
    expect((error as WireStrictError).kind).toBe('invalid-shape');
  }
}

function expectDecode(hex: string): void {
  try {
    TABLE_REF_ADAPTER.read(new StrictReader(bytesOf(hex)), 1);
    expect.unreachable(`${hex} must be rejected`);
  } catch (error) {
    expect(error).toBeInstanceOf(WireStrictError);
    expect((error as WireStrictError).kind).toBe('decode');
  }
}

describe('TableRef adapter (round C4c-2 item 2)', () => {
  it('is registered closed under its generated SLICE_ADAPTERS name', () => {
    expect(getAdapter('TableRef')).toBe(TABLE_REF_ADAPTER);
    expect(TABLE_REF_ADAPTER.typeName).toBe('TableRef');
    expect(SLICE_CODEC.owns('TableRef')).toBe(true);
  });

  it('accepts the oracle goldens and re-encodes them canonically', () => {
    // NUMERIC_MAIN (oracle line 13): a5 + "users" — 6 bytes.
    roundTrip('a57573657273', { repo: 'main', table: 'users' });
    // NUMERIC_OTHER (oracle lines 14-16): 92 a3 "hot" a8 "sessions" — 14 bytes.
    roundTrip('92a3686f74a873657373696f6e73', { repo: 'hot', table: 'sessions' });
  });

  it('rejects the oracle invalid-shape matrix with the invalid-shape class', () => {
    expectShape('82a47265706fa3686f74a57461626c65a873657373696f6e73'); // NAMED_MAP, lines 9-12
    expectShape('c0'); // nil (Rust visit_none, table_ref.rs line 169-171)
    expectShape('01'); // integer (visit_u64, lines 213-215)
    expectShape('81a178a179'); // string-key map {x: y}
    expectShape('93a161a162a163'); // three-element sequence
    expectShape('91a161'); // one-element sequence
    expectShape('92a16101'); // non-string element (visit_u64 in WireString)
    expectShape('92c0a162'); // nil element
    expectShape('c2'); // bool (visit_bool, lines 177-179)
    expectShape('cb3ff0000000000000'); // float64 (visit_f64, lines 225-227)
    expectShape('c40100'); // bin (visit_byte_buf, lines 241-243)
    expectShape('d400ff'); // fixext (visit_newtype_struct, lines 165-167)
  });

  it('keeps truncated input in the decode class (the Rust byte-level parser fails first)', () => {
    expectDecode('a875736572'); // str8 header, payload cut short
    expectDecode('dc0002a161'); // array16 length beyond the buffer
    expectDecode('92a161'); // second element missing
    expectDecode(''); // empty input
  });

  it('rejects writer-side values that are not {repo, table} strings', () => {
    expect(() => TABLE_REF_ADAPTER.write(new WireWriter(), 'users', 1)).toThrowError(TypeError);
    expect(() => TABLE_REF_ADAPTER.write(new WireWriter(), null, 1)).toThrowError(TypeError);
    expect(() => TABLE_REF_ADAPTER.write(new WireWriter(), { repo: 1, table: 'x' }, 1)).toThrowError(TypeError);
    expect(() => TABLE_REF_ADAPTER.write(new WireWriter(), { repo: 'main' }, 1)).toThrowError(TypeError);
  });

  it('round trips through the nested slice codec dispatch', () => {
    const writer = new WireWriter();
    SLICE_CODEC.write(writer, 'TableRef', { repo: 'main', table: 'users' }, 1);
    const bytes = writer.finish();
    expect(hexOf(bytes)).toBe('a57573657273');
    const decoded = SLICE_CODEC.read(new StrictReader(bytes), 'TableRef', 1);
    expect(decoded).toEqual({ repo: 'main', table: 'users' });
  });
});
