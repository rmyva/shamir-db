/**
 * Round C4f (task #2115): the base58 `RecordId` member form through the
 * slice codec. Every accept frame is the exact Rust oracle literal (cited
 * beside the row in `./c4f-standalone-vectors.ts`); every reject class is
 * the exact converted-oracle case (cited inline). The named-form round-trip
 * regression at the end is the item-1 acceptance requirement.
 */

import { describe, expect, it } from 'vitest';

import { WireStrictError } from '../../../primitives/errors.js';
import { StrictReader } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';
import { C4F_ACCEPT_FRAMES, C4F_FIXED_ID, C4F_PREFIXED_ID, C4F_ZERO_ID, C4F_ROOT_FRAMES, C4F_SESSION_ROW_HEX, C4F_SESSION_ROW_VALUE } from './c4f-standalone-vectors.js';
import { C4F_OPERATOR_STATUS_VALUE, C4F_STATUS_ACCEPT_FRAMES, C4F_STATUS_REPOSITORY_VALUE, C4F_STATUS_WAL_HEX } from './c4f-standalone-vectors.js';
import { isSliceExtEnum, isSliceStruct, readSliceValue, writeSliceValue, sliceDepthBudget } from '../../../root/nested.js';
import { decodeDbResponse, encodeDbResponse } from '../../../root/response.js';
import { DB_RESPONSE_PAYLOAD_FIELDS } from '../../../ids/generated/ids.gen.js';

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

describe('round C4f: the base58 RecordId member accept frames', () => {
  it('every accept frame reads to its exact named form and re-encodes byte for byte', () => {
    const expectedByName = new Map(C4F_ACCEPT_FRAMES.map((frame) => [frame.name, frame.hex]));
    for (const row of C4F_ACCEPT_FRAMES) {
      const decoded = readSliceValue(new StrictReader(bytesOfHex(row.hex)), row.type, DEPTH) as Record<string, unknown>;
      const writer = new WireWriter();
      writeSliceValue(writer, row.type, decoded, DEPTH);
      expect(hexOf(writer.finish()), row.name).toBe(expectedByName.get(row.name));
    }
  });

  it('the named forms are the exact oracle member values (present AND absent request_id)', () => {
    const decoded = (name: string): Record<string, unknown> =>
      readSliceValue(
        new StrictReader(bytesOfHex(C4F_ACCEPT_FRAMES.find((frame) => frame.name === name)!.hex)),
        C4F_ACCEPT_FRAMES.find((frame) => frame.name === name)!.type,
        DEPTH,
      ) as Record<string, unknown>;
    expect(decoded('schema-migration-target-zero')).toEqual({ database_identity: C4F_ZERO_ID });
    expect(decoded('corrupt-record-ref-prefixed')).toEqual({ table: 'users', id: C4F_PREFIXED_ID });
    // Absent `request_id` decodes null; `hmac`/`if_exists` through their
    // pinned defaults; `repo` always written (default, NO skip predicate).
    expect(decoded('drop-index-op-absent-request-id')).toEqual({
      drop_index: 'i', table: 't', repo: 'r', hmac: null, if_exists: false, request_id: null,
    });
    expect(decoded('drop-index-op-present-request-id')).toEqual({
      drop_index: 'i', table: 't', repo: 'r', hmac: null, if_exists: false, request_id: C4F_FIXED_ID,
    });
    expect(decoded('rename-index-op-present-request-id')).toEqual({
      rename_index: 'i', to: 'j', table: 't', repo: 'r', if_exists: false, request_id: C4F_FIXED_ID,
    });
    // The nested ext-enum members: `kind` as the plain variant name (`other`,
    // DdlOpKind::Other is a unit variant), the unit `state` as the bare wire
    // string.
    expect(decoded('ddl-op-status')).toEqual({
      op_id: C4F_FIXED_ID,
      kind: 'other',
      state: 'in_progress',
    });
  });

  it('the canonical re-encode of an omitted-optionals named form reproduces the frame', () => {
    // Encode straight from the named form (never decoding first): the three
    // skipped members (`hmac` None, `if_exists` false, `request_id` None)
    // stay OMITTED, so the canonical frame is the 10-byte map(3).
    const writer = new WireWriter();
    writeSliceValue(writer, 'DropIndexOp', {
      drop_index: 'i', table: 't', repo: 'r', hmac: null, if_exists: false, request_id: null,
    }, DEPTH);
    expect(hexOf(writer.finish())).toBe('8300a16901a17402a172');
  });

  it('the named-form value round-trips (regression)', () => {
    for (const row of C4F_ACCEPT_FRAMES) {
      const first = readSliceValue(new StrictReader(bytesOfHex(row.hex)), row.type, DEPTH) as Record<string, unknown>;
      const w1 = new WireWriter();
      writeSliceValue(w1, row.type, first, DEPTH);
      const second = readSliceValue(new StrictReader(w1.finish()), row.type, DEPTH) as Record<string, unknown>;
      expect(second, row.name).toEqual(first);
      const w2 = new WireWriter();
      writeSliceValue(w2, row.type, second, DEPTH);
      expect(hexOf(w2.finish()), row.name).toBe(row.hex);
    }
  });

  it('all five types are generated struct rows, not adapters', () => {
    for (const type of ['SchemaMigrationTarget', 'DdlOpStatus', 'DropIndexOp', 'RenameIndexOp', 'CorruptRecordRef']) {
      expect(isSliceStruct(type), type).toBe(true);
    }
  });
});

describe('round C4f: the oracle-pinned reject classes', () => {
  it('an invalid base58 text at the member is decode (corrupt_record_ref_tests.rs lines 93-98)', () => {
    // map(2) {0: "users", 1: "z"} — 'z' is inside the base58btc alphabet but
    // its one-character value does not decode to 16 bytes. Recount (11 bytes):
    // 1 + 1 + 6 + 1 + 2 = 11; second recount: 22 hex digits, even.
    expect(() => readSliceValue(new StrictReader(bytesOfHex('8200a5757365727301a17a')), 'CorruptRecordRef', DEPTH))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('an ordinary serde String member accepts a UTF-8 bin: CorruptRecordRef.table as bin8 "users", id as canonical string (query_result.rs lines 98-109: plain String::deserialize accepts visit_bytes)', () => {
    // map(2) {0: bin8 of UTF-8 "users", 1: str of the canonical C4F_ZERO_ID}.
    // Recount (27 bytes): 82 (1) + 00 (1) + c4 (1) + 05 (1) + "users" (5) +
    // 01 (1) + b0 (1) + 16 id chars (16) = 27; second recount: 54 hex digits,
    // even.
    const hex = '8200c405757365727301b0' + '31'.repeat(16);
    const decoded = readSliceValue(new StrictReader(bytesOfHex(hex)), 'CorruptRecordRef', DEPTH) as Record<string, unknown>;
    expect(decoded).toEqual({ table: 'users', id: C4F_ZERO_ID });
    // Rust serializes a plain String through its own string visitor: the
    // canonical re-encode is the STRING "users" (never the bin) — 82 00
    // a5 "users" 01 b0 + 16 id chars. Recount (27 bytes): 82 (1) + 00 (1) +
    // a5 (1) + "users" (5) + 01 (1) + b0 (1) + 16 id chars (16) = 27; second
    // recount: 54 hex digits, even.
    const writer = new WireWriter();
    writeSliceValue(writer, 'CorruptRecordRef', decoded, DEPTH);
    expect(hexOf(writer.finish())).toBe('8200a5757365727301b0' + '31'.repeat(16));
  });

  it('a UTF-8 bin of the canonical ASCII at CorruptRecordRef.id is ACCEPTED and re-encoded as a string (query_result.rs lines 98-109: serde String visitor + rmp-serde visit_bytes)', () => {
    // map(2) {0: "users", 1: bin8 of the 16 '1' chars of C4F_ZERO_ID}.
    // Recount (27 bytes): 1 + 1 + 6 + 1 + 2 + 16 = 27; second recount: 54
    // hex digits, even.
    const hex = '8200a5757365727301c410' + '31'.repeat(16);
    const decoded = readSliceValue(new StrictReader(bytesOfHex(hex)), 'CorruptRecordRef', DEPTH) as Record<string, unknown>;
    expect(decoded).toEqual({ table: 'users', id: C4F_ZERO_ID });
    // The canonical write is the STRING (Rust `collect_str`), not the bin:
    // the exact shared-JSON vector frame.
    const writer = new WireWriter();
    writeSliceValue(writer, 'CorruptRecordRef', decoded, DEPTH);
    expect(hexOf(writer.finish())).toBe('8200a5757365727301b031313131313131313131313131313131');
    // The same acceptance for the 21-char fixed id: 82 00 a5 + 5 'users' bytes
    // + 01 + c4 15 = 11 bytes, + 21 chars = 32 bytes; 64 hex digits, even.
    const fixedHex = '8200a5757365727301c415' + Buffer.from(C4F_FIXED_ID, 'ascii').toString('hex');
    expect(readSliceValue(new StrictReader(bytesOfHex(fixedHex)), 'CorruptRecordRef', DEPTH))
      .toEqual({ table: 'users', id: C4F_FIXED_ID });
  });

  it('a malformed-UTF-8 bin at CorruptRecordRef.id is decode (the serde String visitor accepts UTF-8 visit_bytes only)', () => {
    // map(2) {0: "users", 1: bin8(0xff)}. Recount (12 bytes): 1 + 1 + 1 + 5
    // + 1 + 1 + 1 + 1 = 12; second recount: 24 hex digits, even.
    expect(() => readSliceValue(new StrictReader(bytesOfHex('8200a5757365727301c401ff')), 'CorruptRecordRef', DEPTH))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('a bin of non-canonical base58 text at CorruptRecordRef.id is decode (RecordId::from_str + the canonical check still apply)', () => {
    // map(2) {0: "users", 1: bin8 of 17 '1' chars} — 17 leading ones decode
    // to 17 bytes, not 16. Recount (28 bytes): 1 + 1 + 6 + 1 + 2 + 17 = 28;
    // second recount: 56 hex digits, even.
    const hex = '8200a5757365727301c411' + '31'.repeat(17);
    expect(() => readSliceValue(new StrictReader(bytesOfHex(hex)), 'CorruptRecordRef', DEPTH))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('an over-long bin at CorruptRecordRef.id is rejected BEFORE bigint accumulation (the 22-character bound)', () => {
    // map(2) {0: "users", 1: bin8 of 40 '1' chars} — 40 > 22, impossible for
    // any 16-byte id. Recount (51 bytes): 1 + 1 + 1 + 5 + 1 + 1 + 1 + 40 =
    // 51; second recount: 102 hex digits, even.
    const hex = '8200a5757365727301c428' + '31'.repeat(40);
    expect(() => readSliceValue(new StrictReader(bytesOfHex(hex)), 'CorruptRecordRef', DEPTH))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('an over-long str of valid-alphabet text at CorruptRecordRef.id is rejected BEFORE bigint accumulation (the 22-character bound on the string path)', () => {
    // map(2) {0: "users", 1: fixstr(23) of 23 'z' chars — marker b7 is
    // fixstr, not str8} — 23 > 22 and every
    // character is in the base58 alphabet, so only the shared
    // pre-accumulation length guard can reject it. Recount (33 bytes):
    // 1 + 1 + 1 + 5 + 1 + 1 + 23 = 33; second recount: 66 hex digits, even.
    const hex = '8200a5757365727301b7' + '7a'.repeat(23);
    expect(() => readSliceValue(new StrictReader(bytesOfHex(hex)), 'CorruptRecordRef', DEPTH))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('the same valid ASCII-bin is still decode at the strict record_id_string sites (record_id_string_tests.rs lines 165-178)', () => {
    // map(4) {0: "i", 1: "t", 2: "r", 5: bin8 of the C4F_FIXED_ID ASCII}
    // at the Option request_id site. Recount (34 bytes): 1 + 3 + 3 + 3 + 1
    // + 2 + 21 = 34; second recount: 68 hex digits, even.
    const hex = '8400a16901a17402a17205c415' + Buffer.from(C4F_FIXED_ID, 'ascii').toString('hex');
    expect(() => readSliceValue(new StrictReader(bytesOfHex(hex)), 'DropIndexOp', DEPTH))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
    // The strict DdlOpStatus op_id root member: map(3) {0: bin8 ASCII, 1:
    // the bare DdlOpKind::Other unit id 0a, 2: 00}. Recount (29 bytes): 1 +
    // 1 + 2 + 21 + 1 + 1 + 1 + 1 = 29; second recount: 58 hex digits, even.
    const statusHex = '8300c415' + Buffer.from(C4F_FIXED_ID, 'ascii').toString('hex') + '010a0200';
    expect(() => readSliceValue(new StrictReader(bytesOfHex(statusHex)), 'DdlOpStatus', DEPTH))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('encoding rejects an invalid base58 id and a wrong JS type at the lenient member (the write side is always the canonical string)', () => {
    // 'z' is in the alphabet but cannot decode to 16 bytes: decode.
    expect(() => writeSliceValue(new WireWriter(), 'CorruptRecordRef', { table: 'users', id: 'z' }, DEPTH))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
    // A number is the wrong JS type: TypeError.
    expect(() => writeSliceValue(new WireWriter(), 'CorruptRecordRef', { table: 'users', id: 7 }, DEPTH))
      .toThrowError(TypeError);
    // Rust serializes through `collect_str`: the named string writes the
    // string, never a bin.
    const writer = new WireWriter();
    writeSliceValue(writer, 'CorruptRecordRef', { table: 'users', id: C4F_PREFIXED_ID }, DEPTH);
    expect(hexOf(writer.finish())).toBe('8200a5757365727301b531313131327162375156476865354445787778726a');
  });

  it('an unknown member id under deny_unknown_fields is decode (schema_migration_admin_op_tests.rs lines 288-296)', () => {
    // map(2) {0: str16 of 16 '1', 1: nil}. Recount (21 bytes): 1 + 1 + 17 +
    // 1 + 1 = 21; second recount: 42 hex digits, even.
    expect(() => readSliceValue(new StrictReader(bytesOfHex('8200b03131313131313131313131313131313101c0')), 'SchemaMigrationTarget', DEPTH))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('a bin payload at the Option request_id site is decode (record_id_string_tests.rs lines 171-178)', () => {
    // map(4) {0: "i", 1: "t", 2: "r", 5: bin8(16 zeros)}. Recount (29
    // bytes): 1 + 3 + 3 + 3 + 1 + 2 + 16 = 29; second recount: 58 hex
    // digits, even.
    const hex = '8400a16901a17402a17205c410' + '00'.repeat(16);
    expect(() => readSliceValue(new StrictReader(bytesOfHex(hex)), 'DropIndexOp', DEPTH))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('a non-canonical/invalid base58 text at the Option request_id site is decode (record_id_string.rs strict visitor via option::visit_some, lines 43-45)', () => {
    // map(4) {0: "i", 1: "t", 2: "r", 5: "z"} — 'z' is inside the alphabet,
    // but its one-character value does not decode to 16 bytes. Recount (13
    // bytes): 1 + 3 + 3 + 3 + 1 + 2 = 13; second recount: 26 hex digits, even.
    expect(() => readSliceValue(new StrictReader(bytesOfHex('8400a16901a17402a17205a17a')), 'DropIndexOp', DEPTH))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('a WRONG-LENGTH but valid-alphabet base58 text is decode (the exact-16 bound)', () => {
    // map(1) {0: "1"×15} — decodes to 15 bytes, one short. Recount (18
    // bytes): 81 (1) + 00 (1) + af (1) + 15 = 18 bytes; 36 hex digits, even.
    expect(() => readSliceValue(new StrictReader(bytesOfHex('8100af' + '31'.repeat(15))), 'SchemaMigrationTarget', DEPTH))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('every rejection is a WireStrictError with the cited kind', () => {
    const cases: readonly { hex: string; type: string; kind: string }[] = [
      { hex: '8200a5757365727301a17a', type: 'CorruptRecordRef', kind: 'decode' },
      { hex: '8200a5757365727301c401ff', type: 'CorruptRecordRef', kind: 'decode' }, // malformed-UTF-8 bin at the lenient id member
      { hex: '8200b03131313131313131313131313131313101c0', type: 'SchemaMigrationTarget', kind: 'decode' },
      { hex: '8400a16901a17402a17205c410' + '00'.repeat(16), type: 'DropIndexOp', kind: 'decode' },
      { hex: '8400a16901a17402a17205c415' + Buffer.from(C4F_FIXED_ID, 'ascii').toString('hex'), type: 'DropIndexOp', kind: 'decode' }, // VALID ASCII-bin at the strict Option site
      { hex: '8400a16901a17402a17205a17a', type: 'DropIndexOp', kind: 'decode' },
    ];
    for (const testCase of cases) {
      try {
        readSliceValue(new StrictReader(bytesOfHex(testCase.hex)), testCase.type, DEPTH);
        expect.unreachable(`${testCase.hex} must be rejected`);
      } catch (err) {
        expect(err, testCase.hex).toBeInstanceOf(WireStrictError);
        expect((err as WireStrictError).kind, testCase.hex).toBe(testCase.kind);
      }
    }
  });
});

describe('round C4f item 2: the ActivityPage slice accept frames', () => {
  it('the two page frames decode to the exact named form and re-encode byte for byte', () => {
    const empty = readSliceValue(new StrictReader(bytesOfHex('810090')), 'ActivityPage', DEPTH);
    expect(empty).toEqual({ rows: [], continuation: null });
    const writer = new WireWriter();
    writeSliceValue(writer, 'ActivityPage', empty, DEPTH);
    expect(hexOf(writer.finish())).toBe('810090');
    const sessionRow = readSliceValue(new StrictReader(bytesOfHex('810091810087000101a16102a1740302040305040605')), 'ActivityPage', DEPTH);
    expect(sessionRow).toEqual({
      rows: [{
        variant: 'session',
        session_handle: 1,
        user: 'a',
        transport: 't',
        created_at_ns: 2,
        idle_ns: 3,
        open_transactions: 4,
        open_cursors: 5,
      }],
      continuation: null,
    });
    const writer2 = new WireWriter();
    writeSliceValue(writer2, 'ActivityPage', sessionRow, DEPTH);
    expect(hexOf(writer2.finish())).toBe('810091810087000101a16102a1740302040305040605');
  });

  it('a present continuation re-encodes canonically (member 1 written, no skip)', () => {
    // map(2) {0: fixarray(0), 1: "c"} = 82 00 90 01 a1 63 — 1 + 1 + 1 + 1 +
    // 2 = 6 bytes; 12 hex digits, even.
    const writer = new WireWriter();
    writeSliceValue(writer, 'ActivityPage', { rows: [], continuation: 'c' }, DEPTH);
    expect(hexOf(writer.finish())).toBe('82009001a163');
  });
});

describe('round C4f item 2: the DbResponse root frames (activity_page, ddl_op_status)', () => {
  it('every root frame decodes to its exact named form and re-encodes byte for byte', () => {
    for (const frame of C4F_ROOT_FRAMES) {
      const decoded = decodeDbResponse(bytesOfHex(frame.hex));
      expect(decoded, frame.name).toEqual(frame.expected);
      expect(hexOf(encodeDbResponse(decoded)), frame.name).toBe(frame.hex);
    }
  });

  it('encoding straight from the named forms reproduces the frames (canonical re-encode)', () => {
    expect(hexOf(encodeDbResponse({ kind: 'activity_page', page: { rows: [], continuation: null } })))
      .toBe('810b8100810090');
    // Root wrapped frame: map(1) {11 (activity_page)} 81 0b + payload map {0:
    // page} 81 00 + the 22-byte NESTED ActivityPage page (81 00 91 — member 0
    // + the rows fixarray(1)) + the exact 19-byte ActivityRow Session golden.
    // Nested page: 3 + 19 = 22 bytes; root wrapped frame: 4 + 22 = 26 bytes;
    // 52 hex digits, even.
    expect(hexOf(encodeDbResponse({ kind: 'activity_page', page: { rows: [C4F_SESSION_ROW_VALUE], continuation: null } })))
      .toBe('810b8100810091' + C4F_SESSION_ROW_HEX);
    expect(hexOf(encodeDbResponse({ kind: 'ddl_op_status', status: null })))
      .toBe('81188100c0');
    // The `Some` status uses the item-1 oracle-pinned DdlOpStatus members
    // (DdlOpKind::Other is the bare unit id 0x0a on the wire).
    expect(hexOf(encodeDbResponse({
      kind: 'ddl_op_status',
      status: { op_id: C4F_FIXED_ID, kind: 'other', state: 'in_progress' },
    }))).toBe('811881008300b5384466626a584c7468374150767433715150677466010a0200');
  });

  it('the two new payload variants are generated table keys in declaration order', () => {
    const keys = Object.keys(DB_RESPONSE_PAYLOAD_FIELDS);
    expect(keys.indexOf('activity_page')).toBeLessThan(keys.indexOf('shape_stats_page'));
    expect(keys.indexOf('ddl_op_status')).toBeGreaterThan(keys.indexOf('cursor_closed'));
    expect(keys.indexOf('ddl_op_status')).toBeLessThan(keys.indexOf('cancel_outcome'));
    expect(keys, 'activity_page payload member').toContain('activity_page');
    expect(keys, 'ddl_op_status payload member').toContain('ddl_op_status');
  });
});

describe('round C4f item 3: the SelectExpr accept frames', () => {
  it('every SelectExpr accept frame reads to its exact named form and re-encodes byte for byte', () => {
    for (const row of C4F_ACCEPT_FRAMES.filter((frame) => frame.type === 'SelectExpr')) {
      const decoded = readSliceValue(new StrictReader(bytesOfHex(row.hex)), row.type, DEPTH) as Record<string, unknown>;
      const writer = new WireWriter();
      writeSliceValue(writer, row.type, decoded, DEPTH);
      expect(hexOf(writer.finish()), row.name).toBe(row.hex);
    }
  });

  it('the named forms are the exact oracle member values (select_expr_tests.rs lines 58-223)', () => {
    const decoded = (name: string): Record<string, unknown> =>
      readSliceValue(
        new StrictReader(bytesOfHex(C4F_ACCEPT_FRAMES.find((frame) => frame.name === name)!.hex)),
        'SelectExpr',
        DEPTH,
      ) as Record<string, unknown>;
    // The four arithmetic variants share the Field-leaf body (lines 58-113).
    const fieldX = { variant: 'field', path: [1] };
    const fieldY = { variant: 'field', path: [2] };
    expect(decoded('select-expr-add-fields')).toEqual({ variant: 'add', left: fieldX, right: fieldY });
    expect(decoded('select-expr-sub-fields')).toEqual({ variant: 'sub', left: fieldX, right: fieldY });
    expect(decoded('select-expr-mul-fields')).toEqual({ variant: 'mul', left: fieldX, right: fieldY });
    expect(decoded('select-expr-div-fields')).toEqual({ variant: 'div', left: fieldX, right: fieldY });
    expect(decoded('select-expr-field')).toEqual({ variant: 'field', path: [1] });
    // The Literal members decode through the already-slice `SelectExprValue`
    // (the oracle lines 137-223; named forms pinned by the committed
    // `select-expr-value-*` standalone rows).
    expect(decoded('select-expr-literal-null')).toEqual({ variant: 'literal', value: 'Null' });
    expect(decoded('select-expr-literal-bool-true')).toEqual({ variant: 'literal', value: { variant: 'Bool', '0': true } });
    expect(decoded('select-expr-literal-int-5')).toEqual({ variant: 'literal', value: { variant: 'Int', '0': 5 } });
    expect(decoded('select-expr-literal-float-1-5')).toEqual({ variant: 'literal', value: { variant: 'Float', '0': 1.5 } });
    expect(decoded('select-expr-literal-string-x')).toEqual({ variant: 'literal', value: { variant: 'String', '0': 'x' } });
    // The composed nested frame: recursion through the generated graph.
    expect(decoded('select-expr-nested')).toEqual({
      variant: 'add',
      left: fieldX,
      right: { variant: 'sub', left: fieldY, right: fieldX },
    });
  });

  it('a named-form value round-trips through encode and decode (regression)', () => {
    const writer = new WireWriter();
    writeSliceValue(writer, 'SelectExpr', {
      variant: 'mul',
      left: { variant: 'field', path: [1, 2] },
      right: { variant: 'literal', value: { variant: 'Int', '0': 7 } },
    }, DEPTH);
    const decoded = readSliceValue(new StrictReader(writer.finish()), 'SelectExpr', DEPTH);
    expect(decoded).toEqual({
      variant: 'mul',
      left: { variant: 'field', path: [1, 2] },
      right: { variant: 'literal', value: { variant: 'Int', '0': 7 } },
    });
  });

  it('SelectExpr is a generated externally tagged enum table, not an adapter', () => {
    expect(isSliceExtEnum('SelectExpr')).toBe(true);
    expect(isSliceStruct('SelectExpr')).toBe(false);
  });
});

describe('round C4f item 3: the oracle-pinned SelectExpr reject classes', () => {
  it('every converted-oracle reject decodes to the cited kind (select_expr_tests.rs 134-188)', () => {
    // Classes are the shared JSON rows (the Rust oracle
    // `select_expr_tests.rs` 134-188: SelectExpr is a hand-written map-only
    // visitor — nil/array/scalar/empty-map/unknown-id/multi-entry are the
    // serde `decode` class; a signed or string KEY is `invalid-identifier`).
    // Line numbers cite the oracle's assert_error calls verbatim; the
    // `8163c0` frame is the shared JSON row `reject-select-expr-unknown-variant`
    // (the oracle probes the same class with variant id 6 at line 147).
    const cases: readonly { hex: string; kind: string; line: number }[] = [
      { hex: '8163c0', kind: 'decode', line: 147 }, // unknown unsigned variant id at the map-key site
      { hex: '80', kind: 'decode', line: 138 }, // empty map at the enum site
      { hex: 'c0', kind: 'decode', line: 139 }, // nil at the enum site
      { hex: '90', kind: 'decode', line: 140 }, // positional array at the enum site
      { hex: '00', kind: 'decode', line: 141 }, // bare payload id at the enum site
      { hex: '820481009005c0', kind: 'decode', line: 153 }, // two entries in the enum map (probes at 153-162)
      { hex: '81d000c0', kind: 'invalid-identifier', line: 144 }, // signed map key (reject-select-expr-signed-id)
      { hex: '81a178c0', kind: 'invalid-identifier', line: 145 }, // string key at the id position
      { hex: '81048100c0', kind: 'decode', line: 165 }, // Field path not a numeric id array
      { hex: '810482009001c0', kind: 'decode', line: 167 }, // Field unknown member id 1 (deny_unknown_fields)
    ];
    for (const testCase of cases) {
      try {
        readSliceValue(new StrictReader(bytesOfHex(testCase.hex)), 'SelectExpr', DEPTH);
        expect.unreachable(`line ${testCase.line}: ${testCase.hex} must be rejected`);
      } catch (err) {
        expect(err, `line ${testCase.line}`).toBeInstanceOf(WireStrictError);
        expect((err as WireStrictError).kind, `line ${testCase.line}`).toBe(testCase.kind);
      }
    }
  });

  it('a positional payload array at the variant site is positional-struct (select_expr_tests.rs 168-171)', () => {
    // map(1) {4: fixarray(1) fixarray(0)} — the Field payload as an ARRAY.
    // Recount (4 bytes): 81 04 91 90; second recount: 8 hex digits, even.
    expect(() => readSliceValue(new StrictReader(bytesOfHex('81049190')), 'SelectExpr', DEPTH))
      .toThrowError(expect.objectContaining({ kind: 'positional-struct' }));
  });

  it('recursion stays bounded by the generated graph budget, not by a new constant', () => {
    // SLICE_DEPTH_BUDGET is unchanged policy (root-skip-depth.test.ts pins
    // the constant itself); here a frame nested one level deeper than the
    // budget is rejected as the plain budget `decode`, proving the bound is
    // the generated graph's own depth accounting.
    expect(DEPTH).toBe(6); // round C4k remainder: ReadQuery admitted, the derived graph budget moved 5 -> 6
    // Depth accounting: each `Box<SelectExpr>` member consumes exactly one
    // budget level through the generated table recursion (no ad-hoc bound).
    // Round C4k moved the derived budget 4 -> 5 (Select admitted), so the
    // accepted chain is FOUR Add nodes over the Field leaf — outer
    // SelectExpr(5) + the four nested member levels, i.e. depth 5 of the
    // budget 6; the rejected chain below is SIX Add nodes + Field, one
    // level past the budget. Each Add payload is `81 00 82 00 <left> 01
    // <right>` with the innermost leaf Field 1 `810481009101`.
    const leaf = '810481009101';
    const wrap = (inner: string): string => `81008200${inner}01810481009102`;
    const deep = wrap(wrap(wrap(wrap(wrap(leaf)))));
    // Recount #1: the leaf is 6 bytes (12 hex); each `wrap` appends 11 bytes
    // (`81008200` 4 + `01810481009102` 7), so 5 wraps around the 6-byte leaf
    // = 61 bytes. Recount #2: 122 hex digits, even.
    expect(deep.length).toBe(122);
    const decoded = readSliceValue(new StrictReader(bytesOfHex(deep)), 'SelectExpr', DEPTH) as Record<string, unknown>;
    expect(decoded).toMatchObject({ variant: 'add' });
    // One level deeper exceeds the budget and is the budget `decode` error.
    const deeper = wrap(deep); // Recount #1: 61 + 11 = 72 bytes. Recount #2: 144 hex digits, even.
    expect(deeper.length).toBe(144);
    expect(() => readSliceValue(new StrictReader(bytesOfHex(deeper)), 'SelectExpr', DEPTH))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
  });
});

describe('round C4f item 4: the status-side frames (StatusRepository, OperatorStatus, root status)', () => {
  it('both standalone status frames read to the exact oracle-sample named form and re-encode byte for byte', () => {
    for (const row of C4F_STATUS_ACCEPT_FRAMES) {
      const decoded = readSliceValue(new StrictReader(bytesOfHex(row.hex)), row.type, DEPTH) as Record<string, unknown>;
      const writer = new WireWriter();
      writeSliceValue(writer, row.type, decoded, DEPTH);
      expect(hexOf(writer.finish()), row.name).toBe(row.hex);
    }
    const repository = readSliceValue(
      new StrictReader(bytesOfHex(C4F_STATUS_ACCEPT_FRAMES.find((frame) => frame.name === 'status-repository-sample')!.hex)),
      'StatusRepository',
      DEPTH,
    );
    expect(repository).toEqual(C4F_STATUS_REPOSITORY_VALUE);
    const operator = readSliceValue(
      new StrictReader(bytesOfHex(C4F_STATUS_ACCEPT_FRAMES.find((frame) => frame.name === 'operator-status-sample')!.hex)),
      'OperatorStatus',
      DEPTH,
    );
    expect(operator).toEqual(C4F_OPERATOR_STATUS_VALUE);
  });

  it('the adapter-owned `effective` member resolves through the registry (DurabilityOverride default = empty map 80)', () => {
    // The `DurabilityOverride::default()` member bytes are pinned by
    // `repo_ops_tests.rs` ALTER_WITH_DEFAULT_DURABILITY (line 70: `01 80`),
    // so encoding the named repository value reproduces the exact frame.
    // Recount of the constant prefix (`85 00 a3 "db0" 01 a4 "main" 02 80
    // 03 c0 04`): 17 bytes; 34 hex digits, even.
    const writer = new WireWriter();
    writeSliceValue(writer, 'StatusRepository', C4F_STATUS_REPOSITORY_VALUE, DEPTH);
    expect(hexOf(writer.finish())).toBe('8500a364623001a46d61696e028003c004' + C4F_STATUS_WAL_HEX);
    // The named form of the decoded `effective` member: all four adapter
    // keys present, all `null` (the Rust `None`s of `DurabilityOverride::
    // default()`), and `stored` decodes nil to `null` (no skip predicate).
    const decoded = readSliceValue(
      new StrictReader(bytesOfHex(C4F_STATUS_ACCEPT_FRAMES.find((frame) => frame.name === 'status-repository-sample')!.hex)),
      'StatusRepository',
      DEPTH,
    ) as Record<string, unknown>;
    expect(decoded['effective']).toEqual({ wal_commit: null, wal_retention_max_bytes: null, on_wal_retention_exceeded: null, replication_serve: null });
    expect(decoded['stored']).toBeNull();
  });

  it('the root `status` variant (id 26) round-trips through the REAL payload tables', () => {
    const frame = C4F_ROOT_FRAMES.find((candidate) => candidate.name === 'dbresponse-status-sample')!;
    const decoded = decodeDbResponse(bytesOfHex(frame.hex));
    expect(decoded).toEqual({ kind: 'status', status: C4F_OPERATOR_STATUS_VALUE });
    expect(hexOf(encodeDbResponse(decoded))).toBe(frame.hex);
    // Encoding straight from the named form reproduces the frame
    // (canonical re-encode).
    expect(hexOf(encodeDbResponse({ kind: 'status', status: C4F_OPERATOR_STATUS_VALUE }))).toBe(frame.hex);
  });

  it('both status types are generated struct rows and `status` is a generated payload table key', () => {
    expect(isSliceStruct('StatusRepository')).toBe(true);
    expect(isSliceStruct('OperatorStatus')).toBe(true);
    expect(Object.hasOwn(DB_RESPONSE_PAYLOAD_FIELDS, 'status')).toBe(true);
    const keys = Object.keys(DB_RESPONSE_PAYLOAD_FIELDS);
    expect(keys.indexOf('status')).toBeGreaterThan(keys.indexOf('cancel_outcome'));
  });
});
