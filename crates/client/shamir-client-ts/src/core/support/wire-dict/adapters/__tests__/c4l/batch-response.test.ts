/**
 * Round C4l: the `BatchResponse` adapter byte oracles — the exact literals
 * of `converted/roots_side/response_tests.rs` (BATCH_RESPONSE_NUMERIC lines
 * 459-467, BATCH_RESPONSE_MIN_NUMERIC line 480, BATCH_RESPONSE_BROKEN_NUMERIC
 * lines 487-489, the full Batch/TxBatch root frames lines 470-486, the
 * rejection frames of `db_response_batch_minimal_frame_and_typed_rejects`
 * lines 855-905). Each pin breaks when the pinned behavior changes: a
 * changed effective root id (Batch 3 / TxBatch 16) or payload member id
 * changes the frame bytes; a weakened refusal makes the reject cases throw.
 */

import { describe, expect, it } from 'vitest';

import { BATCH_RESPONSE_ADAPTER } from '../../impl/c4l/batch-response.js';
import { getAdapter } from '../../registry.js';
import { WireStrictError } from '../../../primitives/errors.js';
import { MAX_SKIP_DEPTH, StrictReader } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';
import { SLICE_CODEC } from '../../../root/nested.js';
import { decodeDbResponse, encodeDbResponse, type DbResponseValue } from '../../../root/response.js';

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

function decode(hex: string, budget = 5): unknown {
  return BATCH_RESPONSE_ADAPTER.read(new StrictReader(bytesOf(hex)), budget);
}

function encode(value: unknown, budget = 5): string {
  const writer = new WireWriter();
  BATCH_RESPONSE_ADAPTER.write(writer, value, budget);
  return hexOf(writer.finish());
}

function expectRejected(hex: string, kind: WireStrictError['kind']): void {
  try {
    decode(hex);
    expect.unreachable(`${hex} must be rejected`);
  } catch (error) {
    expect(error).toBeInstanceOf(WireStrictError);
    expect((error as WireStrictError).kind).toBe(kind);
  }
}

/**
 * The populated BatchResponse payload — the exact Rust oracle bytes
 * (`response_tests.rs` BATCH_RESPONSE_NUMERIC, 33 bytes): results keyed by
 * the NUMERIC OpSlot 0, the TransactionInfo six-member numeric frame
 * (`TXI_NUMERIC`, status/visibility as unit ids), and NO interner delta.
 */
const BATCH_RESPONSE_NUMERIC =
  '860007' + '018100810190' + '0290' + '038101810001' + '0405' +
  '0586000101000529062a07c30800';

const BATCH_RESPONSE_MIN_NUMERIC = '840007018002900405'; // 9 bytes (lines 477-480)
// The BROKEN golden (lines 483-489): the wrapper decodes, the failure is
// inside `results` where {"u": {}} lacks the REQUIRED `records`.
const BROKEN_ROOT_FRAME = '810381008400070181' + 'a1758002900405';
const BATCH_ROOT_FRAME = '810381' + '00' + BATCH_RESPONSE_NUMERIC; // {3: {0: body}}
const TX_BATCH_ROOT_FRAME = '811081' + '00' + BATCH_RESPONSE_NUMERIC; // {16: {0: body}}

describe('BatchResponse adapter (round C4l)', () => {
  it('is registered closed under its generated SLICE_ADAPTERS name', () => {
    expect(getAdapter('BatchResponse')).toBe(BATCH_RESPONSE_ADAPTER);
    expect(SLICE_CODEC.owns('BatchResponse')).toBe(true);
  });

  it('decodes the populated 33-byte golden and re-encodes it byte for byte', () => {
    expect(bytesOf(BATCH_RESPONSE_NUMERIC).length).toBe(33);
    const decoded = decode(BATCH_RESPONSE_NUMERIC) as Record<string, unknown>;
    // Pinned named-object semantics (`response_tests.rs` BATCH_RESPONSE_NUMERIC):
    // the echo id is the raw QueryValue scalar 7, `results` keys by the
    // NUMERIC OpSlot (the decimal string), the committed TransactionInfo is
    // the six-member numeric frame with the unit-id status/visibility named,
    // and the golden carries no interner delta.
    expect(decoded['id']).toBe(7);
    expect(Object.keys(decoded['results'] as object)).toEqual(['0']);
    expect(decoded['execution_plan']).toEqual([]);
    // The named form of the unit enum is its label (EdgeKind order: explicit, data_flow, both); the golden byte is the index 1.
    expect(decoded['edge_provenance']).toEqual({ '1': { '0': 'data_flow' } });
    expect(decoded['execution_time_us']).toBe(5);
    expect(decoded['transaction']).toEqual({
      tx_id: 1n,
      status: 'committed',
      reason: null,
      abort_code: null,
      error: null,
      snapshot_version: 41n,
      commit_version: 42n,
      materialized: true,
      visibility: 'visible',
    });
    // Roundtrip oracle: re-encoding the decoded named value is byte-exact.
    expect(encode(decoded)).toBe(BATCH_RESPONSE_NUMERIC);
  });

  it('encodes the holes-only MIN frame and fills its decode defaults', () => {
    const min = {
      id: 7,
      results: {},
      execution_plan: [],
      edge_provenance: {},
      execution_time_us: 5,
      transaction: null,
      interner_delta: {},
    };
    expect(encode(min)).toBe(BATCH_RESPONSE_MIN_NUMERIC);
    expect(decode(BATCH_RESPONSE_MIN_NUMERIC)).toEqual(min);
  });

  it('pins the exact 37-byte Batch/TxBatch root frames (ids 3 and 16)', () => {
    // response_tests.rs lines 470-486: both variants wrap the SAME payload
    // as {id: {0: body}}. A changed effective root id or payload member id
    // changes these bytes — the drift oracle.
    const decodedBatch = decodeDbResponse(bytesOf(BATCH_ROOT_FRAME)) as Record<string, unknown>;
    expect(decodedBatch['kind']).toBe('batch');
    const decodedTx = decodeDbResponse(bytesOf(TX_BATCH_ROOT_FRAME)) as Record<string, unknown>;
    expect(decodedTx['kind']).toBe('tx_batch');
    expect(encodeDbResponse(decodedBatch as DbResponseValue)).toEqual(bytesOf(BATCH_ROOT_FRAME));
    expect(encodeDbResponse(decodedTx as DbResponseValue)).toEqual(bytesOf(TX_BATCH_ROOT_FRAME));
    expect(bytesOf(BATCH_ROOT_FRAME).length).toBe(37);
    expect(bytesOf(TX_BATCH_ROOT_FRAME).length).toBe(37);
    // The two frames differ ONLY in the variant id (drift-on-changed-ID).
    expect(BATCH_ROOT_FRAME.slice(0, 4)).toBe('8103');
    expect(TX_BATCH_ROOT_FRAME.slice(0, 4)).toBe('8110');
  });

  it('rejects the broken frame where results lacks the required records', () => {
    // response_tests.rs lines 883-887 (reject(..., Expected::Decode)).
    expect(() => decodeDbResponse(bytesOf(BROKEN_ROOT_FRAME))).toThrowError(WireStrictError);
  });

  it('rejects scalar and positional root payloads with the typed classes', () => {
    // response_tests.rs lines 889-904: {3: 7} is Decode, the positional
    // array is PositionalStruct.
    try {
      decodeDbResponse(bytesOf('810' + '307'));
      expect.unreachable('{3: 7} must be rejected');
    } catch (error) {
      expect(error).toBeInstanceOf(WireStrictError);
      expect((error as WireStrictError).kind).toBe('decode');
    }
    try {
      decodeDbResponse(bytesOf('81039407809005'));
      expect.unreachable('the positional payload must be rejected');
    } catch (error) {
      expect(error).toBeInstanceOf(WireStrictError);
      expect((error as WireStrictError).kind).toBe('positional-struct');
    }
  });

  it('rejects malformed member frames at the payload site', () => {
    // Missing all three required members (id 0 / 2 / 4) — missing_field.
    expectRejected('8305c00680', 'decode');
    // A duplicate member id is serde duplicate_field.
    expectRejected('8200070007', 'decode');
    // An unknown member id is skipped (no deny_unknown_fields): {7: nil}
    // decodes when the required members follow.
    const withUnknown = '8500070180029007c00405';
    expect(() => decode(withUnknown)).not.toThrow();
  });

  it('skips an unknown member at the TOTAL 256-container ledger via full decodeDbResponse', () => {
    // Lane #2618 depth repair: the unknown-member skip of a SUCCESS reply is
    // bounded by the TOTAL physical ledger — every enclosing container
    // counts, exactly like the Rust raw cursor's shared depth ledger — and
    // is independent of the generated slice graph budget (6). Full root
    // regression with the golden header shape `{3: {0: payload}}`: the
    // unknown member 7 is a one-entry MAP carrying the nested arrays, so
    // the frame holds FOUR open maps (root variant map, wrapper map, payload
    // map, unknown-member map) and the arrays get 252 containers; 252 decodes
    // (256 total), 253 refuses (257 total) with the `decode` class. Red on
    // the old code: the skip rode the slice budget and refused past SIX.
    const deepArrays = (depth: number): string => '91'.repeat(depth) + 'c0';
    const batchFrame = (containers: number): Uint8Array => bytesOf(
      '810381' + '00' + // {3: {0: payload}} — the exact BATCH_ROOT_FRAME header
      '84' + '0007' + '0290' + '0405' + // members 0 (id), 2, 4 of the golden
      '078100' + deepArrays(containers), // unknown member 7 = {0: arrays}
    );
    // The decoded named form and types match the holes-only golden exactly
    // (id a safe number, execution_time_us narrowed to number, absent
    // members at their defaults, tombstone key `{}`).
    expect(decodeDbResponse(batchFrame(7))).toEqual({
      kind: 'batch',
      response: {
        id: 7, results: {}, execution_plan: [],
        edge_provenance: {}, execution_time_us: 5, transaction: null, interner_delta: {},
      },
    });
    expect(decodeDbResponse(batchFrame(MAX_SKIP_DEPTH - 4))).toEqual({
      kind: 'batch',
      response: {
        id: 7, results: {}, execution_plan: [],
        edge_provenance: {}, execution_time_us: 5, transaction: null, interner_delta: {},
      },
    });
    expect(() => decodeDbResponse(batchFrame(MAX_SKIP_DEPTH - 3))).toThrowError(
      expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }),
    );
    // The encoder is untouched: the golden root frame still decodes.
    expect(() => decodeDbResponse(bytesOf(BATCH_ROOT_FRAME))).not.toThrow();
  });

  it('rejects writer-side named-form violations with TypeError', () => {
    expect(() => BATCH_RESPONSE_ADAPTER.write(new WireWriter(), 'x', 5)).toThrowError(TypeError);
    expect(() => BATCH_RESPONSE_ADAPTER.write(new WireWriter(), { id: 7 }, 5)).toThrowError(TypeError);
    expect(() =>
      BATCH_RESPONSE_ADAPTER.write(new WireWriter(), { id: 7, execution_time_us: 5n, unknown: 1 }, 5),
    ).toThrowError(TypeError);
    expect(() =>
      BATCH_RESPONSE_ADAPTER.write(new WireWriter(), { id: 7, execution_time_us: -1 }, 5),
    ).toThrowError(TypeError);
    expect(() =>
      BATCH_RESPONSE_ADAPTER.write(new WireWriter(), { id: 7, execution_time_us: 5n, execution_plan: [['a', 2]] }, 5),
    ).toThrowError(TypeError);
  });

  it('rejects depth-budget exhaustion with the decode class', () => {
    expect(() => decode(BATCH_RESPONSE_MIN_NUMERIC, 0)).toThrowError(WireStrictError);
  });
});
