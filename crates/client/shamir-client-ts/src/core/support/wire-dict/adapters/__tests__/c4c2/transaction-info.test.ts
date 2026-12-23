/**
 * Round C4c-2 item 4: the `TransactionInfo` adapter — the hand-written serde
 * of `crates/query/shamir-query-types/src/ops/batch/req/transaction_info.rs`
 * (declaration lines 9-65, the permissive `Fields` Deserialize lines
 * 183-215), pinned by the converted oracle
 * `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/
 * batch_side/transaction_info_tests.rs`. The exact literals below are the
 * oracle's own byte arrays: POPULATED_NUMERIC/POPULATED_NAMED (lines 5-19),
 * MINIMAL_NUMERIC (20-22), VALID_INDETERMINATE (28-32), the visibility
 * frames (204-245) and the rejection cases of the malformed-fields test
 * (115-187). Validated against the actual Rust decode/re-encode in CI.
 */

import { readFileSync } from 'node:fs';

import { describe, expect, it } from 'vitest';

import { TRANSACTION_INFO_ADAPTER } from '../../impl/c4c2/transaction-info.js';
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
  return TRANSACTION_INFO_ADAPTER.read(new StrictReader(bytesOf(hex)), budget);
}

function encodeRoundTrip(value: Record<string, unknown>, hex: string): void {
  const writer = new WireWriter();
  TRANSACTION_INFO_ADAPTER.write(writer, value, 4);
  expect(hexOf(writer.finish())).toBe(hex);
  // The decode side fills every absent optional member with `null`.
  expect(decode(hex)).toEqual({
    reason: null,
    abort_code: null,
    error: null,
    snapshot_version: null,
    commit_version: null,
    visibility: null,
    ...value,
  });
}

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

describe('TransactionInfo adapter (round C4c-2 item 4)', () => {
  it('is registered closed under its generated SLICE_ADAPTERS name', () => {
    expect(getAdapter('TransactionInfo')).toBe(TRANSACTION_INFO_ADAPTER);
    expect(TRANSACTION_INFO_ADAPTER.typeName).toBe('TransactionInfo');
    expect(SLICE_CODEC.owns('TransactionInfo')).toBe(true);
  });

  it('pins the exact oracle bytes of POPULATED_NUMERIC (aborted, ids 0-7, no visibility)', () => {
    // Oracle lines 5-9: map8 — tx_id 7, status ABORTED (bare id 01),
    // reason WireFault {0: 10} (Internal), abort_code 6, error WireFault
    // {0: 6} (Validation), snapshot 5, commit 6, materialized FALSE.
    const hex = '88000701010281000a0306048100060505060607c2';
    encodeRoundTrip(
      {
        tx_id: 7n,
        status: 'aborted',
        reason: { code: 10 },
        abort_code: 6n,
        error: { code: 6 },
        snapshot_version: 5n,
        commit_version: 6n,
        materialized: false,
      },
      hex,
    );
    // The decode side restores absent id 8 as None.
    expect(decode(hex)).toEqual({
      tx_id: 7n,
      status: 'aborted',
      reason: { code: 10 },
      abort_code: 6n,
      error: { code: 6 },
      snapshot_version: 5n,
      commit_version: 6n,
      materialized: false,
      visibility: null,
    });
  });

  it('pins MINIMAL_NUMERIC: optional ids 2-6 and 8 are absent, id 7 always serializes true', () => {
    // Oracle lines 20-27: map3 — tx_id 1, "aborted", materialized true.
    const hex = '830001010107c3';
    encodeRoundTrip({ tx_id: 1n, status: 'aborted', materialized: true }, hex);
    // The same bytes decode with every optional member as None.
    expect(decode(hex)).toEqual({
      tx_id: 1n,
      status: 'aborted',
      reason: null,
      abort_code: null,
      error: null,
      snapshot_version: null,
      commit_version: null,
      materialized: true,
      visibility: null,
    });
  });

  it('applies the materialized true default when id 7 is omitted entirely (oracle lines 93-101)', () => {
    const decoded = decode('8200010101') as { materialized?: boolean };
    expect(decoded.materialized).toBe(true);
    // The default is INVISIBLE on encode: an absent materialized encodes as true.
    const writer = new WireWriter();
    TRANSACTION_INFO_ADAPTER.write(writer, { tx_id: 1n, status: 'aborted' }, 4);
    expect(hexOf(writer.finish())).toBe('830001010107c3');
  });

  it('pins VALID_INDETERMINATE: attempted version present, no visibility, no reason', () => {
    // Oracle lines 13-15: indeterminate(8, 9, 10) — ids 0,1,4,5,6,7;
    // error WireFault {0: 10} (the golden's id-4 payload is `81 00 0a`).
    const hex = '86000801020481000a0509060a07c2';
    encodeRoundTrip(
      {
        tx_id: 8n,
        status: 'indeterminate',
        error: { code: 10 },
        snapshot_version: 9n,
        commit_version: 10n,
        materialized: false,
      },
      hex,
    );
  });

  it('pins the exact oracle bytes of TransactionInfo::committed(1, 41, 42, true)', () => {
    // The response oracle value (response_tests.rs lines 286-288): map6 —
    // ids 0, 1, 5, 6, 7, 8; id 7 true still serialized; visibility bare 00.
    const hex = '86000101000529062a07c30800';
    encodeRoundTrip(
      {
        tx_id: 1n,
        status: 'committed',
        snapshot_version: 41n,
        commit_version: 42n,
        materialized: true,
        visibility: 'visible',
      },
      hex,
    );
  });

  it('keeps id 8 for visibility and rides the slice codec for Pending (oracle lines 190-245)', () => {
    // Oracle pending_numeric lines 237-240: id 8 = {1: {0:5, 1:6, 2:0}} —
    // Pending variant 1, Timeout unit variant 0 of VisibilityPendingReason.
    const hex = '840003010007c308810183000501060200';
    encodeRoundTrip(
      {
        tx_id: 3n,
        status: 'committed',
        materialized: true,
        visibility: { variant: 'pending', visible_through: 5, blocking_version: 6, reason: 'timeout' },
      },
      hex,
    );
    expect(decode(hex)).toEqual({
      tx_id: 3n,
      status: 'committed',
      reason: null,
      abort_code: null,
      error: null,
      snapshot_version: null,
      commit_version: null,
      materialized: true,
      visibility: { variant: 'pending', visible_through: 5, blocking_version: 6, reason: 'timeout' },
    });
  });

  it('encodes an explicit None optional by OMITTING the id, never as nil', () => {
    const writer = new WireWriter();
    TRANSACTION_INFO_ADAPTER.write(
      writer,
      { tx_id: 1n, status: 'aborted', reason: null, abort_code: null, error: null, visibility: null, materialized: true },
      4,
    );
    expect(hexOf(writer.finish())).toBe('830001010107c3');
  });

  it('parses unknown numeric ids permissively (oracle lines 141-149), even repeated ones', () => {
    // Oracle lines 141-146 EXACTLY: map3 {0:1, 1:1(aborted), 9:nil} decodes
    // to minimal(); an unknown id is ONE entry, so decoding stops at the
    // header count instead of reading another (absent) entry past the map.
    expect(
      decode('830001010109c0'),
    ).toEqual({
      tx_id: 1n,
      status: 'aborted',
      reason: null,
      abort_code: null,
      error: null,
      snapshot_version: null,
      commit_version: null,
      materialized: true,
      visibility: null,
    });
    // The same rule holds when the SAME unknown id repeats: both entries are
    // consumed inside the declared map header, never past it.
    expect(
      decode('840001010109c009c2'),
    ).toEqual({
      tx_id: 1n,
      status: 'aborted',
      reason: null,
      abort_code: null,
      error: null,
      snapshot_version: null,
      commit_version: null,
      materialized: true,
      visibility: null,
    });
  });

  it('rejects wrong types, missing required members and duplicate known ids with the decode class', () => {
    // Oracle lines 116-121.
    expectRejected('8200010301', 'decode'); // status id 3 owns no variant
    expectRejected('810001', 'decode'); // missing_status
    expectRejected('83000100020107c3', 'decode'); // duplicate id 0
    expectRejected('920101', 'positional-struct'); // positional array
    // Scalar markers at the struct site: the impl remaps the scalar-header
    // invalid-shape to decode (strict_ids.rs lines 91-110).
    expectRejected('c0', 'decode'); // a complete nil scalar instead of a struct
    expectRejected('a178', 'decode'); // a complete string scalar instead of a struct
  });

  it('enforces the post-decode v3 validate() contract with the decode class (oracle lines 160-187)', () => {
    // committed without visibility (id 5 commit_version present per the
    // committed constructor).
    expectRejected('8400010100052907c3', 'decode');
    // indeterminate with a reason: ids 0,1,2 with reason WireFault {0:6}.
    expectRejected('830001010202810006', 'decode');
    // indeterminate without commit_version.
    expectRejected('8200010102', 'decode');
    // an unknown status id.
    expectRejected('8200010104', 'decode');
    // committed with a reason (the same `_ => Err` arm covers it); the Rust
    // golden also carries visibility id 8 = Visible and commit_version id 6.
    expectRejected('85000101000281000607c30800', 'decode');
    // committed with a Pending visibility whose arithmetic is off
    // (blocking_version != visible_through + 1, visibility_state.rs lines 25-40).
    expectRejected('840001010007c308810183000501070200', 'decode');
  });

  it('rejects budget exhaustion and non-object named-form values', () => {
    expect(() => TRANSACTION_INFO_ADAPTER.read(new StrictReader(bytesOf('830001010107c3')), 0))
      .toThrowError(/depth budget/);
    expect(() => TRANSACTION_INFO_ADAPTER.write(new WireWriter(), null, 4)).toThrowError(TypeError);
    expect(() => TRANSACTION_INFO_ADAPTER.write(new WireWriter(), [], 4)).toThrowError(TypeError);
    expect(() => TRANSACTION_INFO_ADAPTER.write(new WireWriter(), { status: 'aborted' }, 4)).toThrowError(TypeError);
    expect(() => TRANSACTION_INFO_ADAPTER.write(new WireWriter(), { tx_id: 1n }, 4)).toThrowError(TypeError);
    expect(() => TRANSACTION_INFO_ADAPTER.write(new WireWriter(), { tx_id: 1n, status: 'aborted', extra: 1 }, 4))
      .toThrowError(/undeclared field/);
    expect(() => TRANSACTION_INFO_ADAPTER.write(new WireWriter(), { tx_id: -1, status: 'aborted' }, 4))
      .toThrowError(TypeError);
    expect(() => TRANSACTION_INFO_ADAPTER.write(new WireWriter(), { tx_id: 1n, status: 'paused' }, 4))
      .toThrowError(TypeError);
    expect(() => TRANSACTION_INFO_ADAPTER.write(new WireWriter(), { tx_id: 1n, status: 'aborted', materialized: 1 }, 4))
      .toThrowError(TypeError);
  });

  it('decodes the well-formed JSON oracle row transaction-info-minimal byte-identically', () => {
    const vectors = JSON.parse(readFileSync(new URL(
      '../../../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
      import.meta.url,
    ), 'utf8')) as readonly { name: string; hex: string }[];
    const row = vectors.find((vector) => vector.name === 'transaction-info-minimal');
    expect(row).toBeDefined();
    expect(decode(row!.hex)).toEqual({
      tx_id: 1n,
      status: 'aborted',
      reason: null,
      abort_code: null,
      error: null,
      snapshot_version: null,
      commit_version: null,
      materialized: true,
      visibility: null,
    });
    const writer = new WireWriter();
    TRANSACTION_INFO_ADAPTER.write(
      writer,
      { tx_id: 1n, status: 'aborted', materialized: true },
      4,
    );
    expect(hexOf(writer.finish())).toBe(row!.hex);
    expect(row!.hex).toBe('830001010107c3');
  });

  // RED ORACLE (suspected production defect, kept red on purpose): the
  // transaction-info rows in the shared numeric_vectors.json are corrupted —
  // bytes of the status pair (key 01 / value 00) are missing around the
  // status member. The Rust wire encoder/decoder
  // (shamir-query-types wire/codec, IndexedKeys numeric-keyed map) is
  // authoritative; these rows must be regenerated from the Rust harness.
  it('red_transaction_info_json_vector_rows_match_the_numeric_wire', () => {
    const vectors = JSON.parse(readFileSync(new URL(
      '../../../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
      import.meta.url,
    ), 'utf8')) as readonly { name: string; hex: string }[];
    const authoritative = new Map<string, string>([
      ['transaction-info-populated', '88000701010281000a0306048100060505060607c2'],
      ['transaction-info-indeterminate', '86000801020481000a0509060a07c2'],
      ['transaction-info-committed-visible', '840002010007c30800'],
      ['transaction-info-committed-pending', '840003010007c308810183000501060200'],
      // committed status id 0 without visibility: decodes to the validate() reject.
      ['reject-transaction-info-committed-without-visibility', '8200010100'],
    ]);
    const failures: string[] = [];
    for (const [name, hex] of authoritative) {
      const row = vectors.find((vector) => vector.name === name);
      if (row === undefined) {
        failures.push(`${name}: missing from numeric_vectors.json`);
      } else if (row.hex !== hex) {
        failures.push(`${name}: got ${row.hex}, expected ${hex}`);
      }
    }
    expect(failures, 'transaction-info JSON vector rows vs Rust goldens').toEqual([]);
  });
});
