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
import { StrictReader } from '../../../primitives/reader.js';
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

/** The populated BatchResponse payload of response_tests.rs 610-639. */
const BATCH_RESPONSE_NUMERIC =
  '8700070181a175810190029003' + '81a16f81a17501' + '0405' +
  '05860001' + '01a9636f6d6d6974746564' + '0529062a07c30800' +
  '0681a364623' + '082000301919201a16e';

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

  it('decodes the populated 60-byte golden and re-encodes it byte for byte', () => {
    expect(bytesOf(BATCH_RESPONSE_NUMERIC).length).toBe(60);
    const decoded = decode(BATCH_RESPONSE_NUMERIC) as Record<string, unknown>;
    // Pinned named-object semantics (response_tests.rs 610-639): the echo id
    // is the raw QueryValue scalar 7, `results` keys by alias, the committed
    // TransactionInfo keeps its six written fields, and the interner delta
    // is the (u64, String) tuple-pair entries form.
    expect(decoded['id']).toBe(7);
    expect(Object.keys(decoded['results'] as object)).toEqual(['u']);
    expect(decoded['execution_plan']).toEqual([]);
    expect(decoded['edge_provenance']).toEqual({ o: { u: 'data_flow' } });
    expect(decoded['execution_time_us']).toBe(5n);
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
    // The slice `InternerDelta` normalizes small u64 values to `number`
    // (`normalizeInt` in `root/common.ts`).
    expect(decoded['interner_delta']).toEqual({ db0: { epoch: 3, entries: [[1, 'n']] } });
    // Roundtrip oracle: re-encoding the decoded named value is byte-exact.
    expect(encode(decoded)).toBe(BATCH_RESPONSE_NUMERIC);
  });

  it('encodes the holes-only MIN frame and fills its decode defaults', () => {
    const min = {
      id: 7,
      results: {},
      execution_plan: [],
      edge_provenance: {},
      execution_time_us: 5n,
      transaction: null,
      interner_delta: {},
    };
    expect(encode(min)).toBe(BATCH_RESPONSE_MIN_NUMERIC);
    expect(decode(BATCH_RESPONSE_MIN_NUMERIC)).toEqual(min);
  });

  it('pins the exact 64-byte Batch/TxBatch root frames (ids 3 and 16)', () => {
    // response_tests.rs lines 470-486: both variants wrap the SAME payload
    // as {id: {0: body}}. A changed effective root id or payload member id
    // changes these bytes — the drift oracle.
    const decodedBatch = decodeDbResponse(bytesOf(BATCH_ROOT_FRAME)) as Record<string, unknown>;
    expect(decodedBatch['kind']).toBe('batch');
    const decodedTx = decodeDbResponse(bytesOf(TX_BATCH_ROOT_FRAME)) as Record<string, unknown>;
    expect(decodedTx['kind']).toBe('tx_batch');
    expect(encodeDbResponse(decodedBatch as DbResponseValue)).toEqual(bytesOf(BATCH_ROOT_FRAME));
    expect(encodeDbResponse(decodedTx as DbResponseValue)).toEqual(bytesOf(TX_BATCH_ROOT_FRAME));
    expect(bytesOf(BATCH_ROOT_FRAME).length).toBe(64);
    expect(bytesOf(TX_BATCH_ROOT_FRAME).length).toBe(64);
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
