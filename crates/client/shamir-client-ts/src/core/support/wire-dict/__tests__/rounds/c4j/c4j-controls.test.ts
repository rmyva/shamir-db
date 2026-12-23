/**
 * Round C4j (task #2137) controls over the operand-bearing write ops and
 * the data terminals: every class is the exact converted-oracle case, read
 * through the slice codec (`readSliceValue`) exactly like the earlier
 * rounds' controls.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { StrictReader } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';
import { readSliceValue, sliceDepthBudget, writeSliceValue } from '../../../root/nested.js';

const DEPTH = sliceDepthBudget();

interface VectorRecord {
  readonly name: string;
  readonly family: string;
  readonly type: string;
  readonly kind: 'accept' | 'reject';
  readonly hex: string;
  readonly error?: string;
}

const vectors = JSON.parse(readFileSync(new URL(
  '../../../../../../../../../../crates/query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
), 'utf8')) as readonly VectorRecord[];

function bytesOfHex(hex: string): Uint8Array {
  if (hex.length === 0 || hex.length % 2 !== 0 || !/^[0-9a-f]*$/.test(hex)) {
    throw new Error(`malformed vector hex "${hex}"`);
  }
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i += 1) {
    out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

function read(hex: string, type: string): unknown {
  const reader = new StrictReader(bytesOfHex(hex));
  const value = readSliceValue(reader, type, DEPTH);
  reader.finish();
  return value;
}

function write(type: string, value: unknown): string {
  const writer = new WireWriter();
  writeSliceValue(writer, type, value, DEPTH);
  return Array.from(writer.finish())
    .map((byte) => byte.toString(16).padStart(2, '0'))
    .join('');
}

describe('round C4j: the write-op and data-terminal controls', () => {
  it('the SetOp rejects fail with their oracle classes through the slice codec', () => {
    // Every class is the exact oracle case (`set_op_tests.rs` lines
    // 117-149): the undeclared member id 3 appended to the COMPLETE valid
    // scalar sample is `decode` (deny_unknown_fields); the bool at the
    // TableRef site is `invalid-shape` (the wire TableRef visitor,
    // ops/table_ref.rs lines 177-179); the trailing bytes after a valid
    // frame and the scalar struct site (`c0`) are `decode`.
    const expectations: Readonly<Record<string, string>> = {
      'reject-setop-unknown-member': 'decode',
      'reject-setop-wrong-table-ref-type': 'invalid-shape',
      'reject-setop-trailing-bytes': 'decode',
      'reject-setop-scalar-nil': 'decode',
    };
    expect(Object.keys(expectations).length).toBe(4);
    for (const [name, kind] of Object.entries(expectations)) {
      const vector = vectors.find((candidate) => candidate.name === name);
      expect(vector?.error, name).toBe(kind);
      expect(() => read(vector!.hex, 'SetOp'), name)
        .toThrowError(expect.objectContaining({ kind }));
    }
  });

  it('the UpdateOp rejects fail with their oracle classes through the slice codec', () => {
    // Every class is the exact oracle case (`update_op_tests.rs` lines
    // 231-273): the undeclared member id 5 is `decode`; the string at the
    // u64 `expected_version` site is `decode`; the bool at the TableRef
    // site is `invalid-shape`; trailing bytes and the scalar struct site
    // are `decode`.
    const expectations: Readonly<Record<string, string>> = {
      'reject-updateop-unknown-member': 'decode',
      'reject-updateop-wrong-expected-version-type': 'decode',
      'reject-updateop-wrong-table-ref-type': 'invalid-shape',
      'reject-updateop-trailing-bytes': 'decode',
      'reject-updateop-scalar-nil': 'decode',
    };
    expect(Object.keys(expectations).length).toBe(5);
    for (const [name, kind] of Object.entries(expectations)) {
      const vector = vectors.find((candidate) => candidate.name === name);
      expect(vector?.error, name).toBe(kind);
      expect(() => read(vector!.hex, 'UpdateOp'), name)
        .toThrowError(expect.objectContaining({ kind }));
    }
  });

  it('the SchemaMigrationStatusRequest rejects fail with their oracle classes', () => {
    // The extra request field under `deny_unknown_fields` is `decode`
    // (`schema_migration_admin_op_tests.rs` lines 279-287); the scalar at
    // the struct site is the shared `decode` class (the same struct-map
    // rule the oracle pins for the sibling DTOs, lines 298-304).
    const vector = vectors.find((candidate) => candidate.name === 'reject-schema-migration-status-request-unknown-member');
    expect(vector?.error).toBe('decode');
    expect(() => read(vector!.hex, 'SchemaMigrationStatusRequest'))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
    expect(() => read('c0', 'SchemaMigrationStatusRequest'))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('a scalar where any new struct is expected throws decode (shared struct rule)', () => {
    // The Rust decoder expects the keyed member map at every new struct
    // site; a scalar marker is the `decode` class (`readStructPayload`, the
    // same conversion the oracle pins for the SetOp/UpdateOp scalar sites).
    for (const type of ['SetOp', 'UpdateOp', 'SchemaMigrationStatusRequest', 'UpdateSelect', 'InsertOp']) {
      expect(() => read('c0', type), type).toThrowError(expect.objectContaining({ kind: 'decode' }));
    }
  });

  it('UpdateOp omitted select decodes through the pinned defaults and re-encodes canonically', () => {
    // The oracle frame (`update_op_tests.rs` lines 246-276): the `set`
    // member is the scalar DVal String "v" and the `select` member is
    // present but EMPTY — `return_mode` has `#[serde(default)]`
    // (default `changed`, ops/write/types.rs lines 17-25) and `fields` is
    // skip-None. INPUT `83 00 a5 "users" 02 a1 "v" 03 80` = 14 bytes
    // (second recount: 28 hex digits, even); the canonical re-encode ALWAYS
    // writes the defaulted `changed(1)`: `83 00 a5 "users" 02 a1 "v" 03
    // 81 00 01` = 16 bytes (second recount: 32 hex digits, even).
    const decoded = read('8300a5757365727302a1760380', 'UpdateOp') as Record<string, unknown>;
    expect(decoded).toEqual({
      update: { repo: 'main', table: 'users' },
      where: null,
      set: 'v',
      select: { return_mode: 'changed', fields: null },
      expected_version: null,
    });
    expect(write('UpdateOp', decoded)).toBe('8300a5757365727302a17603810001');
  });

  it('the InsertOp tombstone member 1 is refused with the decode class (owner admission granted)', () => {
    // InsertOp is now a generated slice struct (round fkts5); the skipped
    // tombstone hole frame `82 00 a5 "users" 01 90` is refused by
    // `deny_unknown_fields` (the tombstone member id 1 owns NO row), the
    // `decode` class.
    expect(() => read('8200a575736572730190', 'InsertOp'))
      .toThrowError(expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }));
  });

  it('QueryValue rejects the ext and integer-key forms as decode (round C4j2 D1 moved the f32 and UTF-8 bin-key forms to ACCEPT)', () => {
    // Every class follows from the hand-written visitor (shamir-types
    // `value.rs` lines 165-318): there is NO `visit_ext`, so the ext marker
    // is serde `invalid_type` → `decode`; the map visitor decodes
    // `Key = String` (lines 285-315), so an integer key (`81 00 01`) is
    // `decode`. The float32 marker and the valid-UTF-8 bin key are ACCEPTED
    // since round C4j2 (D1 decoder parity, `query_value_parity_tests.rs`);
    // they are pinned in `c4j2-controls.test.ts`.
    for (const hex of ['d40001', '810001']) {
      expect(() => read(hex, 'QueryValue'), hex).toThrowError(expect.objectContaining({ kind: 'decode' }));
      expect(() => read(hex, 'InsertedRecord'), hex).toThrowError(expect.objectContaining({ kind: 'decode' }));
    }
  });

  it('QueryValue promotes a uint64 above i64::MAX to the Big decimal string', () => {
    // `visit_u64` (value.rs lines 186-195): above `i64::MAX` the value
    // promotes to `Big`, whose encode is the DECIMAL STRING (value.rs line
    // 71: `serializer.serialize_str`). The frame `cf ff..ff` (9 bytes)
    // decodes to the 20-char string and re-encodes as the canonical
    // fixstr16 `b4` + 20 bytes = 21 bytes (second recount: 42 hex digits,
    // even).
    const decoded = read('cfffffffffffffffff', 'QueryValue');
    expect(decoded).toBe('18446744073709551615');
    expect(write('QueryValue', decoded)).toBe('b43138343436373434303733373039353531363135');
  });

  it('a repeated QueryValue map key is refused as decode (master insert_strict)', () => {
    // insert_strict (master value.rs ~292-315): persisted and untrusted
    // bytes are STRICT — a duplicate map member is a typed decode error
    // (`duplicate map key: "a"`), never a collapse or override. INPUT
    // `82 a1 "a" 01 a1 "a" 02` = 8 bytes; the decode throws `decode` for
    // both the QueryValue and InsertedRecord decodes. The separate alias
    // occurrence cap is a different rule and is unchanged.
    expect(() => read('82a16101a16102', 'QueryValue')).toThrowError(
      expect.objectContaining({ kind: 'decode' }),
    );
    expect(() => read('82a16101a16102', 'InsertedRecord')).toThrowError(
      expect.objectContaining({ kind: 'decode' }),
    );
  });

  it('InsertedRecord is refused in wire mode in both directions', () => {
    // Rust `ops/write/inserted_record.rs`: `Serialize` and `Deserialize`
    // always return the custom error "InsertedRecord requires numeric wire
    // encoding" — the
    // numeric wire has NO InsertedRecord form (`wire/codec/entry.rs` maps
    // the custom error to `Decode`).
    expect(() => read('82a16202a16101', 'InsertedRecord')).toThrowError(
      expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }),
    );
    expect(() => write('InsertedRecord', { entries: [{ key: 'b', value: 2 }, { key: 'a', value: 1 }] }))
      .toThrowError(expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }));
    // The QueryValue adapter keeps the unsorted wire order (IndexMap
    // insertion order) — the second assertion pins that difference.
    expect(write('QueryValue', { entries: [{ key: 'b', value: 2 }, { key: 'a', value: 1 }] }))
      .toBe('82a16202a16101');
  });
});
