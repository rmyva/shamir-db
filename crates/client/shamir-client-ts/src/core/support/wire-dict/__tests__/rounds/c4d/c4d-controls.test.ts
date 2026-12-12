/**
 * Round C4d controls (task #257): the root `repl` frame of `DbRequest`
 * (the NEWTYPE payload variant over the `ReplRequest` ext enum), the
 * `SchemaMigrationPredecessor` byte-array member rules. The round's
 * standalone accept goldens live in `./c4d-standalone-vectors.ts` and are
 * exercised (with the count and exhaustiveness checks) by
 * `root/__tests__/root-nested-standalone.test.ts`; the adapter reject /
 * wrong-shape / exhaustiveness controls live in
 * `../adapters/__tests__/c4d/requests.test.ts`.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { WireStrictError } from '../../../primitives/errors.js';
import { StrictReader } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';
import { encodeDbRequest, decodeDbRequest } from '../../../root/request.js';
import { isSliceAdapter, isSliceExtEnum, isSliceStruct, readSliceValue, writeSliceValue, sliceDepthBudget } from '../../../root/nested.js';

interface VectorRecord {
  readonly name: string;
  readonly family: string;
  readonly type: string;
  readonly kind: 'accept' | 'reject';
  readonly hex: string;
  readonly error?: string;
}

const vectors = JSON.parse(readFileSync(new URL(
  '../../../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
), 'utf8')) as readonly VectorRecord[];

function bytesOfHex(hex: string): Uint8Array {
  if (hex.length === 0 || hex.length % 2 !== 0 || !/^[0-9a-f]*$/.test(hex)) {
    throw new Error(`malformed hex "${hex}"`);
  }
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i += 1) {
    out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes).map((byte) => byte.toString(16).padStart(2, '0')).join('');
}

const DEPTH = sliceDepthBudget();

describe('round C4d: the root repl frame of DbRequest', () => {
  // Hand-derived from the oracle NUMERIC hello frame
  // (`converted/admin_side/repl_request_tests.rs` line 50:
  // `81 00 82 00 01 01 a1 6e`) wrapped by the root externally tagged
  // grammar `{8: payload}` with NO synthetic member wrapper (round C4d
  // review fix: the NEWTYPE payload IS the enum value). Recount (10 bytes):
  // 81 = root map(1), 08 = root variant id 8 (repl), then the 8 ReplRequest
  // bytes 81 00 82 00 01 01 a1 6e. Second recount: 20 hex digits, even,
  // character-identical to `8108` + the oracle line 50 literal.
  const ROOT_REPL_HEX = '8108810082000101a16e';
  // The rejected legacy WRAPPER form: the same frame whose repl payload is a
  // one-entry member map `{0: <enum bytes>}` — the root NEWTYPE carries no
  // such member, so the enum reader sees map(1) {0: map(...)} and fails
  // reading `proto_ver: u32` from the inner map (`decode`). Recount (12
  // bytes): 81 08 81 00 + the 8 enum bytes; 24 hex digits, even.
  const ROOT_REPL_WRAPPER_HEX = '81088100810082000101a16e';

  it('decodeDbRequest reads the repl frame to the named form and re-encodes byte for byte', () => {
    const decoded = decodeDbRequest(bytesOfHex(ROOT_REPL_HEX));
    expect(decoded).toEqual({
      op: 'repl',
      variant: 'hello',
      proto_ver: 1,
      node_id: 'n',
      capabilities: null,
    });
    expect(hexOf(encodeDbRequest(decoded))).toBe(ROOT_REPL_HEX);
  });

  it('encodeDbRequest writes the same frame from the named form', () => {
    const hex = hexOf(encodeDbRequest({
      op: 'repl',
      variant: 'hello',
      proto_ver: 1,
      node_id: 'n',
      capabilities: null,
    }));
    expect(hex).toBe(ROOT_REPL_HEX);
  });

  it('an invalid `{0: ...}` member wrapper at the repl payload is NOT the grammar', () => {
    expect(() => decodeDbRequest(bytesOfHex(ROOT_REPL_WRAPPER_HEX)))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('the shared root-family vector for repl is canonical through both directions', () => {
    const vector = vectors.find((candidate) => candidate.name === 'dbrequest-repl-frame-hello');
    expect(vector).toBeDefined();
    expect(vector!.family).toBe('root');
    expect(vector!.hex).toBe(ROOT_REPL_HEX);
  });
});

describe('round C4d: the SchemaMigrationPredecessor byte-array member rules', () => {
  const canonical = '82010002dc0020' + '00'.repeat(32);

  it('the canonical zero frame decodes to the named form and re-encodes byte for byte', () => {
    const decoded = readSliceValue(new StrictReader(bytesOfHex(canonical)), 'SchemaMigrationPredecessor', DEPTH);
    expect(decoded).toEqual({
      migration_id: null,
      ordinal: 0,
      checksum: new Uint8Array(32),
    });
    const writer = new WireWriter();
    writeSliceValue(writer, 'SchemaMigrationPredecessor', decoded, DEPTH);
    expect(hexOf(writer.finish())).toBe(canonical);
  });

  it('a wrong element count is the decode class (serde invalid-length)', () => {
    // map(2) {1: 0, 2: array16(31)} — one byte short.
    const bytes = '82010002dc001f' + '00'.repeat(31);
    expect(() => readSliceValue(new StrictReader(bytesOfHex(bytes)), 'SchemaMigrationPredecessor', DEPTH))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('a byte outside 0..255 is the decode class (serde invalid-value)', () => {
    // map(2) {1: 0, 2: array16(32) whose FIRST element is uint16 0x0100}.
    const bytes = '82010002dc0020' + 'cd0100' + '00'.repeat(31);
    expect(() => readSliceValue(new StrictReader(bytesOfHex(bytes)), 'SchemaMigrationPredecessor', DEPTH))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('a bin frame is NOT the byte-array grammar (array of integers only)', () => {
    // map(2) {1: 0, 2: bin8(32)} — the checksum is c4, not dc 00 20.
    const bytes = '82010002c420' + '00'.repeat(32);
    expect(() => readSliceValue(new StrictReader(bytesOfHex(bytes)), 'SchemaMigrationPredecessor', DEPTH))
      .toThrowError();
  });

  it('migration_id keeps its hole and a positive control carries the REQUIRED ordinal (id 1)', () => {
    // map(3) {0: "m", 1: 0, 2: array16(32) of zeros}: id 0 present is FINE
    // (migration_id is a real member) and the REQUIRED `ordinal` member
    // (request.rs line 22: `pub ordinal: u64`, no default) MUST be present —
    // the oracle comment (schema_migration_admin_op_tests.rs lines 188-191)
    // keeps ids 1/2 stable. Recount (42 bytes): 83 = map(3), 00 a1 6d
    // (migration_id "m"), 01 00 (ordinal 0), 02 dc 00 20 + 32 zeros;
    // 1 + 3 + 2 + 4 + 32 = 42 bytes, 84 hex digits, even.
    const bytes = '8300a16d010002dc0020' + '00'.repeat(32);
    const decoded = readSliceValue(new StrictReader(bytesOfHex(bytes)), 'SchemaMigrationPredecessor', DEPTH);
    expect(decoded).toEqual({ migration_id: 'm', ordinal: 0, checksum: new Uint8Array(32) });
    // map(2) {1: 0, 5: nil}: id 5 is unknown under deny_unknown_fields.
    const unknown = '82010005c0';
    expect(() => readSliceValue(new StrictReader(bytesOfHex(unknown)), 'SchemaMigrationPredecessor', DEPTH))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
    // map(2) {0: "m", 2: checksum} WITHOUT the required ordinal id 1 is
    // serde `missing_field` — the `decode` class.
    const missingOrdinal = '8200a16d02dc0020' + '00'.repeat(32);
    expect(() => readSliceValue(new StrictReader(bytesOfHex(missingOrdinal)), 'SchemaMigrationPredecessor', DEPTH))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('the predecessor family is a generated struct row, not an adapter', () => {
    expect(isSliceStruct('SchemaMigrationPredecessor')).toBe(true);
    expect(isSliceAdapter('SchemaMigrationPredecessor')).toBe(false);
    // Round C4l: `ReplRequest` gained a `root-enum` SLICE_ADAPTERS row while
    // REMAINING a generated ext-enum table (`nested.gen.ts` carries both).
    expect(isSliceAdapter('ReplRequest')).toBe(true);
    expect(isSliceExtEnum('ReplRequest')).toBe(true);
  });
});
