/**
 * Round C4a: the externally tagged enum family (`VisibilityWait`,
 * `VisibilityState`) as seen THROUGH the root codecs — the named-form shapes,
 * the `{id: nil}` unit form, the Rust error classes at the enum site and at
 * the struct-variant payload site, the `deny_unknown_fields` rejection, and
 * the default-mutation regression for the new root variants.
 *
 * Byte rules pinned by the Rust oracle
 * `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/read_side/visibility_tests.rs`
 * (goldens lines 43-113, rejections lines 121-155) and the shared
 * typed-error contract (`typed_error_contract.rs` via `entry.rs`, which maps
 * the generated visitor's error strings at ANY nesting depth).
 */

import { describe, expect, it } from 'vitest';

import { WireStrictError } from '../../primitives/errors.js';
import { StrictReader } from '../../primitives/reader.js';
import { WireWriter } from '../../primitives/writer.js';
import { readSliceValue, sliceDepthBudget } from '../nested.js';
import {
  DB_REQUEST_IDS,
  DB_REQUEST_PAYLOAD_FIELDS,
  DB_RESPONSE_IDS,
} from '../../ids/generated/ids.gen.js';
import { decodeDbRequest, encodeDbRequest } from '../request.js';
import { decodeDbResponse } from '../response.js';

interface RootVariantEntry {
  readonly id: number;
  readonly unit: boolean;
  readonly rust: string;
}

const REQUEST_TABLE = DB_REQUEST_IDS as unknown as Readonly<Record<string, RootVariantEntry>>;
const REQUEST_PAYLOADS = DB_REQUEST_PAYLOAD_FIELDS;
const RESPONSE_TABLE = DB_RESPONSE_IDS as unknown as Readonly<Record<string, RootVariantEntry>>;

function strictKindOf(run: () => unknown): string {
  try {
    run();
  } catch (err) {
    if (err instanceof WireStrictError) {
      return err.kind;
    }
    throw err;
  }
  return 'no-error';
}

describe('round C4a: named-form shapes of the externally tagged enums', () => {
  it('a unit variant encodes the bare id and a struct variant the one-entry map, through tx_commit', () => {
    // {6: {0: 4, 1: 00, 2: "db0", 3: 9}} — visibility_wait = Some(Strict).
    const strict = encodeDbRequest({
      op: 'tx_commit',
      query_version: 4,
      visibility_wait: 'strict',
      db: 'db0',
      tx_handle: 9,
    });
    expect(Array.from(strict)).toEqual([
      0x81, 0x06, 0x84, 0x00, 0x04, 0x01, 0x00, 0x02, 0xa3, 0x64, 0x62, 0x30, 0x03, 0x09,
    ]);
    // {6: {0: 4, 1: {1: {0: cc fa}}, 2: "db0", 3: 9}} — Some(Bounded{250}):
    // the struct variant is the one-entry map {1: payload-map{0: timeout_ms}};
    // 250 is a one-byte UINT8 payload (cc fa), never the two-byte UINT16 form.
    const bounded = encodeDbRequest({
      op: 'tx_commit',
      query_version: 4,
      visibility_wait: { variant: 'bounded', timeout_ms: 250 },
      db: 'db0',
      tx_handle: 9,
    });
    expect(Array.from(bounded.slice(0, 8))).toEqual([0x81, 0x06, 0x84, 0x00, 0x04, 0x01, 0x81, 0x01]);
    expect(bounded[8]).toBe(0x81);
    expect(bounded[9]).toBe(0x00);
    expect(Array.from(bounded.slice(10, 12))).toEqual([0xcc, 0xfa]);
    expect(Array.from(bounded.slice(12))).toEqual([0x02, 0xa3, 0x64, 0x62, 0x30, 0x03, 0x09]);
    expect(bounded.length).toBe(19);
    // Recount #1 (byte enumeration, 19 bytes):
    // 81 06 84 00 04 01 81 01 81 00 cc fa 02 a3 64 62 30 03 09.
    // Recount #2 (group decomposition): [81 06]=2 + [84 00 04]=3 +
    // [01 81 01]=3 (key 1, variant id 1 = bounded) + [81 00 cc fa]=4
    // (payload map, key 0, UINT8 250) + [02 a3 64 62 30 03 09]=7 → 2+3+3+4+7=19.
    // Both forms decode to their exact named-form values.
    expect(decodeDbRequest(strict)).toEqual({
      op: 'tx_commit',
      query_version: 4,
      visibility_wait: 'strict',
      db: 'db0',
      tx_handle: 9,
    });
    expect(decodeDbRequest(bounded)).toEqual({
      op: 'tx_commit',
      query_version: 4,
      visibility_wait: { variant: 'bounded', timeout_ms: 250 },
      db: 'db0',
      tx_handle: 9,
    });
  });

  it('the {id: nil} map form of a unit variant decodes to the unit variant (oracle line 151-154)', () => {
    // {6: {0: 4, 1: {0: nil}, 2: "db0", 3: 9}} — visibility_wait = {0: nil},
    // which the Rust decoder resolves to Strict; the canonical re-encode is
    // the bare id 00.
    const id = (REQUEST_TABLE.tx_commit as RootVariantEntry).id;
    const bytes = new Uint8Array([
      0x81, id, 0x84, 0x00, 0x04, 0x01, 0x81, 0x00, 0xc0, 0x02, 0xa3, 0x64, 0x62, 0x30, 0x03, 0x09,
    ]);
    const decoded = decodeDbRequest(bytes);
    expect(decoded.visibility_wait).toBe('strict');
    // The re-encode canonicalizes to the bare id (the strict form above).
    expect(encodeDbRequest(decoded)).toEqual(
      encodeDbRequest({
        op: 'tx_commit',
        query_version: 4,
        visibility_wait: 'strict',
        db: 'db0',
        tx_handle: 9,
      }),
    );
  });

  it('a unit variant under a map key rejects a NON-nil payload with decode (oracle line 146)', () => {
    // {6: {0: 4, 1: {0: 1}, ...}} — the unit variant carries a non-nil value.
    const id = (REQUEST_TABLE.tx_commit as RootVariantEntry).id;
    const bytes = new Uint8Array([
      0x81, id, 0x84, 0x00, 0x04, 0x01, 0x81, 0x00, 0x01, 0x02, 0xa3, 0x64, 0x62, 0x30, 0x03, 0x09,
    ]);
    expect(strictKindOf(() => decodeDbRequest(bytes))).toBe('decode');
  });
});

describe('round C4a: Rust error classes at the externally tagged enum site', () => {
  const txCommitId = (REQUEST_TABLE.tx_commit as RootVariantEntry).id;

  function txCommitFrame(visibilityWait: readonly number[]): Uint8Array {
    // {6: {0: 4, 1: <visibilityWait>, 2: "db0", 3: 9}}
    return new Uint8Array([
      0x81, txCommitId, 0x84, 0x00, 0x04, 0x01, ...visibilityWait, 0x02, 0xa3, 0x64, 0x62, 0x30, 0x03, 0x09,
    ]);
  }

  it('a bare id of a struct variant is invalid-shape (lib.rs payload_ids arm)', () => {
    // visibility_wait = 01 (bare id of Bounded, a payload variant).
    expect(strictKindOf(() => decodeDbRequest(txCommitFrame([0x01])))).toBe('invalid-shape');
  });

  it('an unknown variant id is invalid-identifier (entry.rs maps EXTERNAL_ENUM_INVALID_IDENTIFIER)', () => {
    // visibility_wait = 05 — no VisibilityWait variant owns id 5.
    expect(strictKindOf(() => decodeDbRequest(txCommitFrame([0x05])))).toBe('invalid-identifier');
  });

  it('a map with a second entry is multiple-entries', () => {
    // visibility_wait = {0: nil, 1: nil}.
    expect(strictKindOf(() => decodeDbRequest(txCommitFrame([0x82, 0x00, 0xc0, 0x01, 0xc0])))).toBe(
      'multiple-entries',
    );
  });

  it('a scalar where the struct-variant payload map is expected is decode, not invalid-shape', () => {
    // visibility_wait = {1: 7} — the payload of Bounded is a scalar.
    expect(strictKindOf(() => decodeDbRequest(txCommitFrame([0x81, 0x01, 0x07])))).toBe('decode');
  });

  it('a positional payload array at the struct variant is positional-struct (oracle line 133)', () => {
    // visibility_wait = {1: [7]} — the payload is a positional array.
    expect(strictKindOf(() => decodeDbRequest(txCommitFrame([0x81, 0x01, 0x91, 0x07])))).toBe(
      'positional-struct',
    );
  });

  it('a reply SKIPS the Pending unknown member id 3; the strict slice read refuses it (oracle line 124-127)', () => {
    // visibility_observed(1): {0: 7, 1: {1: {0: 3, 1: 4, 2: 0, 3: nil}}} —
    // member 1 is the externally tagged Pending state as the outer map
    // {1: payload-map} (variant id 1, payload member fields 0 visible_through,
    // 1 blocking_version, 2 reason), carrying the unknown member id 3.
    // A DbResponse payload ESTABLISHES the reply scope (lane #2618), so the
    // `deny_unknown_fields` Pending map SKIPS member 3 instead of refusing
    // it — asserting a refusal here contradicted the scope the root codec
    // itself sets. The strict refusal still holds on the standalone slice
    // read of the same state bytes (a request or non-reply context).
    const id = (RESPONSE_TABLE.visibility_observed as RootVariantEntry).id;
    const bytes = new Uint8Array([
      0x81, id, 0x82, 0x00, 0x07, 0x01, 0x81, 0x01, 0x84, 0x00, 0x03, 0x01, 0x04, 0x02, 0x00, 0x03, 0xc0,
    ]);
    expect(decodeDbResponse(bytes)).toEqual({
      kind: 'visibility_observed',
      version: 7,
      visibility: { variant: 'pending', visible_through: 3, blocking_version: 4, reason: 'timeout' },
    });
    // STRICT (no reply scope): the same Pending map refuses member 3 with
    // the `decode` class (oracle lines 124-127).
    const stateBytes = new Uint8Array([0x81, 0x01, 0x84, 0x00, 0x03, 0x01, 0x04, 0x02, 0x00, 0x03, 0xc0]);
    expect(strictKindOf(() => readSliceValue(new StrictReader(stateBytes), 'VisibilityState', sliceDepthBudget())))
      .toBe('decode');
    // Neighbour unchanged: WITHOUT the unknown member the strict read holds.
    const clean = new Uint8Array([0x81, 0x01, 0x83, 0x00, 0x03, 0x01, 0x04, 0x02, 0x00]);
    expect(readSliceValue(new StrictReader(clean), 'VisibilityState', sliceDepthBudget())).toEqual({
      variant: 'pending', visible_through: 3, blocking_version: 4, reason: 'timeout',
    });
  });

  it('an out-of-range unit-enum member (reason) is decode (oracle line 139)', () => {
    // visibility_observed(1): {0: 7, 1: {1: {0: 3, 1: 4, 2: 5}}} — the outer
    // map {1: payload-map} (variant id 1 = Pending), and reason id 5 is
    // outside VisibilityPendingReason's two-variant declaration order.
    const id = (RESPONSE_TABLE.visibility_observed as RootVariantEntry).id;
    const bytes = new Uint8Array([0x81, id, 0x82, 0x00, 0x07, 0x01, 0x81, 0x01, 0x83, 0x00, 0x03, 0x01, 0x04, 0x02, 0x05]);
    expect(strictKindOf(() => decodeDbResponse(bytes))).toBe('decode');
  });

  it('a scalar where the nested slice STRUCT visibility_observed payload is expected is decode', () => {
    // {1: 0} — the whole visibility_observed payload is a scalar.
    const id = (RESPONSE_TABLE.visibility_observed as RootVariantEntry).id;
    const bytes = new Uint8Array([0x81, id, 0x00]);
    expect(strictKindOf(() => decodeDbResponse(bytes))).toBe('decode');
  });
});

describe('round C4a: strictness of the new root variants', () => {
  it('encode rejects a struct-variant value without the variant discriminator', () => {
    expect(() =>
      encodeDbRequest({
        op: 'tx_commit',
        query_version: 4,
        visibility_wait: { timeout_ms: 5 },
        db: 'db0',
        tx_handle: 9,
      }),
    ).toThrowError(TypeError);
    expect(() =>
      encodeDbRequest({
        op: 'tx_commit',
        query_version: 4,
        visibility_wait: { variant: 'strict', timeout_ms: 5 },
        db: 'db0',
        tx_handle: 9,
      }),
    ).toThrowError(TypeError);
    expect(() =>
      encodeDbRequest({
        op: 'tx_commit',
        query_version: 4,
        visibility_wait: 5,
        db: 'db0',
        tx_handle: 9,
      }),
    ).toThrowError(TypeError);
  });

  it('encode rejects a REQUIRED VisibilityWait member given as null (only Option members may be null)', () => {
    expect(() =>
      encodeDbRequest({
        op: 'wait_for_visibility',
        query_version: 4,
        db: 'db0',
        repo: 'main',
        version: 42,
        visibility_wait: null,
      }),
    ).toThrowError(TypeError);
  });

  it('the absent Option member of tx_commit is None and is OMITTED, never nil', () => {
    // {6: {0: 4, 2: "db0", 3: 9}} — a 3-entry map, no key 1 at all.
    const encoded = encodeDbRequest({ op: 'tx_commit', query_version: 4, db: 'db0', tx_handle: 9 });
    expect(Array.from(encoded)).toEqual([0x81, 0x06, 0x83, 0x00, 0x04, 0x02, 0xa3, 0x64, 0x62, 0x30, 0x03, 0x09]);
    expect(decodeDbRequest(encoded)).toEqual({
      op: 'tx_commit',
      query_version: 4,
      visibility_wait: null,
      db: 'db0',
      tx_handle: 9,
    });
  });

  it('the pinned default of an absent member is copied per application (regression)', () => {
    // tx_commit.query_version carries the pinned Rust default
    // `default_query_version` = 0; wait_for_visibility too. The default is a
    // scalar, but the regression asserts a later decode is unaffected by
    // mutating a previously decoded value object.
    const encoded = encodeDbRequest({ op: 'tx_commit', db: 'db0', tx_handle: 9 });
    const first = decodeDbRequest(encoded);
    expect(first.query_version).toBe(0);
    (first as Record<string, unknown>)['query_version'] = 99;
    expect(decodeDbRequest(encoded).query_version).toBe(0);
    expect(Array.from(encoded)).toEqual([
      0x81, 0x06, 0x83, 0x00, 0x00, 0x02, 0xa3, 0x64, 0x62, 0x30, 0x03, 0x09,
    ]);
  });

  it('the pinned ARRAY default is copied per application (regression)', () => {
    // Brief-required companion of the scalar regression above:
    // `create_scram_user.roles` carries the pinned Rust default `[]` (dv: []
    // in the generated payload table), so a frame omitting `roles` decodes it
    // fresh per application. A decoded ARRAY is mutable, so mutating one
    // decode's roles must not affect a later decode of the SAME bytes.
    const id = (REQUEST_TABLE.create_scram_user as RootVariantEntry).id;
    // {3: {0: "u", 1: "p"}} — required name/password only; roles omitted.
    const bytes = new Uint8Array([0x81, id, 0x82, 0x00, 0xa1, 0x75, 0x01, 0xa1, 0x76]);
    const first = decodeDbRequest(bytes);
    expect(Array.isArray(first.roles)).toBe(true);
    expect(first.roles).toEqual([]);
    (first.roles as string[]).push('mutated');
    const second = decodeDbRequest(bytes);
    expect(second.roles).toEqual([]);
    expect(second.roles).not.toBe(first.roles);
    expect(second.roles).toEqual(decodeDbRequest(bytes).roles);
  });

  it('the generated payload table owns wait_for_visibility, execute and tx_execute (the C4m admission)', () => {
    // Round C4m: `execute`/`tx_execute` joined the member-map payload tables
    // over the adapter-owned `BatchRequest` — no unsupported known request
    // variant remains. Encoding `execute` WITHOUT its required members fails
    // closed with the strict invalid-shape class.
    expect('wait_for_visibility' in REQUEST_PAYLOADS).toBe(true);
    expect('execute' in REQUEST_PAYLOADS).toBe(true);
    expect('tx_execute' in REQUEST_PAYLOADS).toBe(true);
    expect(() => encodeDbRequest({ op: 'execute' })).toThrowError(
      expect.objectContaining({ kind: 'invalid-shape' }),
    );
  });

  it('a constructed wait_for_visibility frame round trips', () => {
    const value = {
      op: 'wait_for_visibility',
      query_version: 4,
      db: 'db0',
      repo: 'main',
      version: 42,
      visibility_wait: { variant: 'bounded', timeout_ms: 250 },
    };
    const encoded = encodeDbRequest(value);
    const writer = new WireWriter();
    writer.writeMapHeader(1);
    writer.writeUnsigned((REQUEST_TABLE.wait_for_visibility as RootVariantEntry).id);
    writer.writeMapHeader(5);
    writer.writeUnsigned(0);
    writer.writeUnsigned(4);
    writer.writeUnsigned(1);
    writer.writeStr('db0');
    writer.writeUnsigned(2);
    writer.writeStr('main');
    writer.writeUnsigned(3);
    writer.writeUnsigned(42);
    writer.writeUnsigned(4);
    writer.writeMapHeader(1);
    writer.writeUnsigned(1);
    writer.writeMapHeader(1);
    writer.writeUnsigned(0);
    // 250 encodes as the one-byte UINT8 form cc fa (whole frame 25 bytes;
    // recount: 2+3+5+6+2+7, as in the vectors golden test above).
    writer.writeUnsigned(250);
    expect(Array.from(encoded)).toEqual(Array.from(writer.finish()));
    expect(decodeDbRequest(encoded)).toEqual(value);
  });
});
