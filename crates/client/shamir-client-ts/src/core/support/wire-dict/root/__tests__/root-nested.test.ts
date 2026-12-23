/**
 * Round C3 acceptance item 4: the nested slice types (plain unit enums,
 * transparent newtypes, plain structs) and the root variants they complete,
 * driven by the generated tables and the shared numeric vectors.
 *
 * Every new shared `root` accept vector decodes to its EXACT named-form value
 * (sample values derived by hand from the snapshot and the Rust oracles
 * `roots_side/request_tests.rs`, `indexed_keys.rs`, `cursor_id.rs` and
 * `shamir-types/src/entries/secret.rs`) and re-encodes byte for byte. The
 * reject vectors pin the Rust `decode` class for a unit-enum index outside
 * the declaration order and a wrong member type. The `skip_serializing_if`
 * omission (never nil), the pinned `default` decode values, the nested
 * struct recursion and the depth budget are asserted on the generated
 * tables through `nested.ts`. Every claim is count-checked.
 *
 * The per-type STANDALONE nested-slice families live in
 * `root-nested-standalone.test.ts` (split by concern).
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { WireStrictError } from '../../primitives/errors.js';
import { StrictReader } from '../../primitives/reader.js';
import { WireWriter } from '../../primitives/writer.js';
import { DB_REQUEST_PAYLOAD_FIELDS, DB_RESPONSE_PAYLOAD_FIELDS } from '../../ids/generated/ids.gen.js';
import { decodeDbRequest, encodeDbRequest } from '../request.js';
import { decodeDbResponse, encodeDbResponse } from '../response.js';
import { readSliceValue, writeSliceValue, sliceDepthBudget, sliceEnumVariants } from '../nested.js';

const DB_REQUEST_PAYLOAD_TABLE = DB_REQUEST_PAYLOAD_FIELDS;
const DB_RESPONSE_PAYLOAD_TABLE = DB_RESPONSE_PAYLOAD_FIELDS;

interface VectorRecord {
  readonly name: string;
  readonly family: string;
  readonly type: string;
  readonly kind: 'accept' | 'reject';
  readonly hex: string;
  readonly error?: string;
  readonly variant?: string;
}

const vectors = JSON.parse(readFileSync(new URL(
  '../../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
), 'utf8')) as readonly VectorRecord[];

const NEW_ACCEPT_NAMES = [
  'dbrequest-create-scram-user',
  'dbrequest-create-scram-user-none',
  'dbrequest-tx-begin',
  'dbrequest-tx-begin-null-isolation',
  'dbrequest-fetch-next',
  'dbrequest-fetch-next-none',
  'dbrequest-cancel-cursor',
  'dbrequest-change-password-verify',
  'dbrequest-change-password-verify-revoke-all',
  'dbresponse-cancel-outcome',
  'dbresponse-cursor-closed',
  'dbresponse-shape-stats-page',
] as const;

const NEW_REJECT_NAMES = [
  'dbrequest-reject-tx-begin-enum-out-of-range',
  'dbrequest-reject-fetch-next-wrong-member-type',
  'dbrequest-reject-change-password-verify-missing-active-keys',
  'dbrequest-reject-change-password-verify-unknown-active-keys',
] as const;

/** The decoded named-form payload of each new accept vector. */
const SAMPLES: Readonly<Record<string, Record<string, unknown>>> = {
  'dbrequest-create-scram-user': {
    name: 'alice', password: 'pw', roles: ['reader'], hmac: 'cafe',
  },
  'dbrequest-create-scram-user-none': {
    name: 'alice', password: 'pw', roles: [], hmac: null,
  },
  'dbrequest-tx-begin': {
    query_version: 0, db: 'db0', repo: 'main', isolation: 'serializable',
  },
  'dbrequest-tx-begin-null-isolation': {
    query_version: 0, db: 'db0', repo: 'main', isolation: null,
  },
  'dbrequest-fetch-next': { cursor_id: 5, page_size: 7 },
  'dbrequest-fetch-next-none': { cursor_id: 5, page_size: null },
  'dbrequest-cancel-cursor': { cursor_id: 5 },
  'dbrequest-change-password-verify': {
    client_proof_old: new Uint8Array([2]),
    new_salt: new Uint8Array([3]),
    new_stored_key: new Uint8Array([4]),
    new_server_key: new Uint8Array([5]),
    active_keys: 'keep_active',
  },
  'dbrequest-change-password-verify-revoke-all': {
    client_proof_old: new Uint8Array([2]),
    new_salt: new Uint8Array([3]),
    new_stored_key: new Uint8Array([4]),
    new_server_key: new Uint8Array([5]),
    active_keys: 'revoke_all',
  },
  'dbresponse-cancel-outcome': { outcome: 'not_cancellable' },
  'dbresponse-cursor-closed': { cursor_id: 5 },
  'dbresponse-shape-stats-page': {
    page: {
      rows: [],
      other: { executions: 0, total_nanos: 0, errors: 0 },
      tracked: 0,
      truncated: false,
    },
  },
};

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

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes)
    .map((byte) => byte.toString(16).padStart(2, '0'))
    .join('');
}

function decodeOf(type: string): (bytes: Uint8Array) => Record<string, unknown> {
  return type === 'DbRequest' ? (bytes) => decodeDbRequest(bytes) : (bytes) => decodeDbResponse(bytes);
}

function encodeOf(type: string): (value: object) => Uint8Array {
  return type === 'DbRequest'
    ? (value) => encodeDbRequest(value as { op: string })
    : (value) => encodeDbResponse(value as { kind: string });
}

function tagOf(type: string): 'op' | 'kind' {
  return type === 'DbRequest' ? 'op' : 'kind';
}

describe('round C3 nested slice: shared root accept vectors', () => {
  it('every new accept vector decodes to its EXACT named form and re-encodes byte for byte', () => {
    const failures: string[] = [];
    for (const name of NEW_ACCEPT_NAMES) {
      const vector = vectors.find((candidate) => candidate.name === name && candidate.kind === 'accept');
      if (vector === undefined) {
        failures.push(`missing accept vector "${name}"`);
        continue;
      }
      const decoded = decodeOf(vector.type)(bytesOfHex(vector.hex));
      const expected = { [tagOf(vector.type)]: vector.variant, ...SAMPLES[name] };
      if (JSON.stringify(decoded) !== JSON.stringify(expected)) {
        failures.push(`${name}: decoded ${JSON.stringify(decoded)} != ${JSON.stringify(expected)}`);
        continue;
      }
      const reEncoded = hexOf(encodeOf(vector.type)(decoded));
      if (reEncoded !== vector.hex) {
        failures.push(`${name}: re-encoded ${reEncoded} != ${vector.hex}`);
      }
    }
    expect(failures, `${NEW_ACCEPT_NAMES.length} new vectors`).toEqual([]);
    // The six retired api-token vectors are now JSON rejects (tombstoned slots
    // in the frozen manifest), so 17 → 11; the second key choice makes 12.
    expect(NEW_ACCEPT_NAMES.length).toBe(12);
  });

  it('the new reject vectors fail with the Rust decode class', () => {
    for (const name of NEW_REJECT_NAMES) {
      const vector = vectors.find((candidate) => candidate.name === name);
      expect(vector?.error, name).toBe('decode');
      try {
        decodeOf(vector!.type)(bytesOfHex(vector!.hex));
        expect.unreachable(`${name} must be rejected`);
      } catch (err) {
        expect(err, name).toBeInstanceOf(WireStrictError);
        expect((err as WireStrictError).kind, name).toBe('decode');
      }
    }
  });
});

describe('round C3 nested slice: unit enum members', () => {
  it('a unit enum member is the bare unsigned declaration index, named as the snapshot wire string', () => {
    // tx_begin carries isolation = serializable as the bare index 1 (the
    // second declaration variant of IsolationLevel).
    const decoded = decodeDbRequest(bytesOfHex(
      vectors.find((candidate) => candidate.name === 'dbrequest-tx-begin')!.hex,
    ));
    expect(decoded['isolation']).toBe('serializable');
    const writer = new WireWriter();
    writeSliceValue(writer, 'IsolationLevel', 'pessimistic', 4);
    const reader = new StrictReader(writer.finish());
    expect(reader.readU64()).toBe(2n);
  });

  it('an index outside the declaration order is the decode class, on the member and on the slice codec', () => {
    expect(() => decodeDbRequest(bytesOfHex(
      vectors.find((candidate) => candidate.name === 'dbrequest-reject-tx-begin-enum-out-of-range')!.hex,
    ))).toThrowError(expect.objectContaining({ kind: 'decode' }));
    const writer = new WireWriter();
    writer.writeUnsigned(3);
    const reader = new StrictReader(writer.finish());
    expect(() => readSliceValue(reader, 'IsolationLevel', 4)).toThrowError(WireStrictError);
  });

  it('the named-form write takes exactly the snapshot wire names', () => {
    const writer = new WireWriter();
    writeSliceValue(writer, 'CancelOutcome', 'already_committing', 4);
    const round = new StrictReader(writer.finish());
    expect(readSliceValue(round, 'CancelOutcome', 4)).toBe('already_committing');
    expect(sliceEnumVariants('CancelOutcome')).toEqual([
      'cancelled', 'already_finished', 'already_committing', 'not_cancellable',
    ]);
    expect(() => writeSliceValue(new WireWriter(), 'CancelOutcome', 'cancelled ', 4)).toThrowError(TypeError);
  });
});

describe('round C3 nested slice: transparent newtypes and struct recursion', () => {
  it('CursorId and SecretString members are their inner values with no wrapper', () => {
    // fetch_next carries cursor_id as the bare u64; create_scram_user the
    // password as the plain string — both pinned by the accept vectors above.
    const fetched = decodeDbRequest(bytesOfHex(
      vectors.find((candidate) => candidate.name === 'dbrequest-fetch-next')!.hex,
    ));
    expect(fetched['cursor_id']).toBe(5);
    const created = decodeDbRequest(bytesOfHex(
      vectors.find((candidate) => candidate.name === 'dbrequest-create-scram-user')!.hex,
    ));
    expect(created['password']).toBe('pw');
  });

  it('nested structs recurse through the tables (two levels: shape_stats_page)', () => {
    const decoded = decodeDbResponse(bytesOfHex(
      vectors.find((candidate) => candidate.name === 'dbresponse-shape-stats-page')!.hex,
    ));
    const page = decoded['page'] as Record<string, unknown>;
    expect((page['rows'] as readonly unknown[]).length).toBe(0);
    expect(page['other']).toEqual({ executions: 0, total_nanos: 0, errors: 0 });
    // re-encode round trip through the nested codec directly
    const writer = new WireWriter();
    writeSliceValue(writer, 'ShapeStatsPage', page, 4);
    const reader = new StrictReader(writer.finish());
    expect(readSliceValue(reader, 'ShapeStatsPage', 4)).toEqual(page);
  });

  it('skip_serializing_if omits the member, never nil (is_false, FkAction::is_no_action)', () => {
    // CreateDbOp.if_not_exists (is_false): false is OMITTED, true is written.
    const falseForm: Record<string, unknown> = { create_db: 'db0', if_not_exists: false };
    const trueForm: Record<string, unknown> = { create_db: 'db0', if_not_exists: true };
    const falseBytes = (() => {
      const writer = new WireWriter();
      writeSliceValue(writer, 'CreateDbOp', falseForm, 4);
      return writer.finish();
    })();
    const trueBytes = (() => {
      const writer = new WireWriter();
      writeSliceValue(writer, 'CreateDbOp', trueForm, 4);
      return writer.finish();
    })();
    // falseForm = fixmap(1){0:"db0"}; trueForm = fixmap(2){0:"db0",1:true}.
    expect(hexOf(falseBytes)).toBe('81' + '00' + 'a3' + hexOf(new TextEncoder().encode('db0')));
    expect(hexOf(trueBytes)).toBe('82' + '00' + 'a3' + hexOf(new TextEncoder().encode('db0')) + '01' + 'c3');
    const falseRound = new StrictReader(falseBytes);
    expect(readSliceValue(falseRound, 'CreateDbOp', 4)).toEqual(falseForm);
    const trueRound = new StrictReader(trueBytes);
    expect(readSliceValue(trueRound, 'CreateDbOp', 4)).toEqual(trueForm);
    // FkAction::is_no_action: 'no_action' omitted, 'cascade' written.
    // Rust `ForeignKeyDto.ref_field: IdPath` (admin/types/db/schema_ops.rs 337,
    // serialize check 382-384, deserialize check 424-426): the numeric one-
    // segment field-id path, never a string.
    const noAction: Record<string, unknown> = { ref_table: 'users', ref_field: [1], on_delete: 'no_action', on_update: 'no_action' };
    const cascade: Record<string, unknown> = { ...noAction, on_update: 'cascade' };
    const noActionBytes = (() => {
      const writer = new WireWriter();
      writeSliceValue(writer, 'ForeignKeyDto', noAction, 4);
      return writer.finish();
    })();
    const cascadeBytes = (() => {
      const writer = new WireWriter();
      writeSliceValue(writer, 'ForeignKeyDto', cascade, 4);
      return writer.finish();
    })();
    // noAction = fixmap(2){0,1}; cascade = fixmap(3){0,1,3}: the extra entry
    // is EXACTLY the key byte 03 and the bare variant index 02 of 'cascade'
    // (the third declaration variant of FkAction) — two bytes, no more.
    expect(noActionBytes[0]).toBe(0x82);
    expect(cascadeBytes[0]).toBe(0x83);
    expect(cascadeBytes.length).toBe(noActionBytes.length + 2);
    expect(Array.from(cascadeBytes.slice(-2))).toEqual([0x03, 0x02]);
    const cascadeRound = new StrictReader(cascadeBytes);
    expect(readSliceValue(cascadeRound, 'ForeignKeyDto', 4)).toEqual(cascade);
    const noActionRound = new StrictReader(noActionBytes);
    expect(readSliceValue(noActionRound, 'ForeignKeyDto', 4)).toEqual(noAction);
  });

  it('a pinned Rust default is the decode result of an ABSENT member', () => {
    // {4: {1:"db0",2:"main",3:1}} — tx_begin WITHOUT query_version: decodes
    // with default_query_version = 0 (db_message.rs).
    const bytes = bytesOfHex('81048301a364623002a46d61696e0301');
    const decoded = decodeDbRequest(bytes);
    expect(decoded['query_version']).toBe(0);
    // The TS encoder omits only the skipped None member (isolation, index 03,
    // `skip_serializing_if = Option::is_none`); query_version carries its
    // serde `default` but NO skip predicate, so the encode still writes the
    // key 00 with the default value 0 — a 3-entry map {0:0, 1:"db0", 2:"main"}.
    expect(hexOf(encodeDbRequest({
      op: 'tx_begin', query_version: 0, db: 'db0', repo: 'main', isolation: null,
    }))).toBe('810483000001a364623002a46d61696e');
  });

  it('the depth budget is computed from the generated table graph, not from input', () => {
    // Round C4k remainder admitted `ReadQuery`: the longest generated
    // chain is now ReadQuery -> Select -> SelectItem -> SelectExpr ->
    // SelectExprValue = 5 graph levels; a root payload adds exactly one
    // more level (still graph-DERIVED by computeSliceDepthBudget, never
    // copied from the Rust library default; boundary controls in
    // `__tests__/rounds/c4j/c4k-controls.test.ts`).
    expect(sliceDepthBudget()).toBe(6);
  });

  it('get_record decodes and encodes the Rust GetRecord oracle frame exactly', () => {
    // Numeric round: the Rust golden GET_RECORD_DESIGN_NUMERIC
    // (fixtures.rs ~line 505, 66 bytes) carries the FIVE-member payload of
    // db_message.rs `GetRecord`: 81 16 (root map {22:}) | 85 (the FIVE-
    // member payload map) | 00 a3 "db0" | 01 a4 "main" | 02 a5 "users"
    // | 03 c4 10 (07 x16) | 04 91 92 a4 "main" c4 10 (00..0f) — the
    // mandatory scope fence `scopes: [["main", Inc 00..0f]]`.
    const key = new Uint8Array(16).fill(0x07);
    const incarnation = new Uint8Array([0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f]);
    const hex =
      '81168500a364623001a46d61696e02a5757365727303c410' + '07'.repeat(16)
      + '049192a46d61696ec410000102030405060708090a0b0c0d0e0f';
    expect(hex.length).toBe(132);
    const decoded = decodeDbRequest(bytesOfHex(hex));
    expect(decoded['op']).toBe('get_record');
    expect(decoded['db']).toBe('db0');
    expect(decoded['repo']).toBe('main');
    expect(decoded['table']).toBe('users');
    expect(decoded['key']).toEqual(key);
    expect(decoded['scopes']).toEqual([{ repo: 'main', incarnation }]);
    expect(
      hexOf(encodeDbRequest({ op: 'get_record', db: 'db0', repo: 'main', table: 'users', key, scopes: [{ repo: 'main', incarnation }] })),
    ).toBe(hex);
  });

  it('get_record rejects a wrong-length RecordId key with the decode class', () => {
    // Same frame with a 15-byte bin key: 81 16 | 84 | 00 a3 "db0"
    // | 01 a4 "main" | 02 a5 "users" | 03 c4 0f (07 x15) — 39 bytes (24 of
    // header and members + 15 key bytes), 78 hex chars.
    const hex =
      '81168400a364623001a46d61696e02a5757365727303c40f' + '07'.repeat(15);
    expect(hex.length).toBe(78);
    try {
      decodeDbRequest(bytesOfHex(hex));
      expect.unreachable('a 15-byte key must be rejected');
    } catch (error) {
      expect(error).toBeInstanceOf(WireStrictError);
      expect((error as WireStrictError).kind).toBe('decode');
    }
  });

  it('tx_committed joins the payload tables through the item-4 adapter seed (round C4c-2 item 4)', () => {
    // The C4c-2 item-4 seed: the adapter-riding response variant joins the
    // payload tables (alongside the item-2 `get_record`), its single member
    // `transaction` dispatching through the `TransactionInfo` adapter.
    expect('get_record' in DB_REQUEST_PAYLOAD_TABLE).toBe(true);
    expect('tx_committed' in DB_RESPONSE_PAYLOAD_TABLE).toBe(true);
    // The response oracle: DbResponse::TxCommitted { transaction:
    // TransactionInfo::committed(1, 41, 42, true) } (response_tests.rs lines
    // 283-289) — root map {17: payload}; PAYLOAD map {0: <TransactionInfo>};
    // the TransactionInfo map 6 {0: 1,
    // 1: committed (the numeric TransactionStatus outcome 0 = committed,
    // per the transaction_info.rs struct field doc), 5: 41, 6: 42, 7: true,
    // 8: Visible = bare id 00}.
    // `materialized` (id 7) is ALWAYS serialized even when true; the
    // `None` optional ids 2-4 are omitted, the Some ids 5, 6, 8 present.
    const hex = '8111810086000101000529062a07c30800';
    const decoded = decodeDbResponse(bytesOfHex(hex));
    expect(decoded).toEqual({
      kind: 'tx_committed',
      transaction: {
        tx_id: 1n,
        status: 'committed',
        reason: null,
        abort_code: null,
        error: null,
        snapshot_version: 41n,
        commit_version: 42n,
        materialized: true,
        visibility: 'visible',
      },
    });
    expect(hexOf(encodeDbResponse(decoded))).toBe(hex);
  });

  it('every new root accept vector is covered by the generated payload tables', () => {
    const outside: string[] = [];
    for (const name of NEW_ACCEPT_NAMES) {
      const vector = vectors.find((candidate) => candidate.name === name)!;
      if (vector.variant === undefined) {
        outside.push(name);
        continue;
      }
      const table = vector.type === 'DbRequest'
        ? DB_REQUEST_PAYLOAD_TABLE
        : DB_RESPONSE_PAYLOAD_TABLE;
      if (!(vector.variant in table)) {
        outside.push(name);
      }
    }
    expect(outside).toEqual([]);
  });
});

describe('round C4c-2: the new adapter-riding root vectors', () => {
  it('the dbrequest-get-record vector keeps the oracle bytes and round trips through the root codec', () => {
    // Numeric round: the Rust golden (numeric_vectors.json, `dbrequest-get-record`)
    // carries the FIVE-member payload of db_message.rs `GetRecord`: 81 16
    // (root map {22:}), 85 (the FIVE-member payload map), 00 a3 "db0",
    // 01 a4 "main", 02 a5 "users", 03 c4 10 + 07 x16 (the strict bin-8
    // `record_id_wire` key), 04 91 92 a4 "main" c4 10 + 00..0f (the
    // mandatory scope fence `scopes: [[repo: str, incarnation: bin16]]`).
    const vector = vectors.find((candidate) => candidate.name === 'dbrequest-get-record');
    expect(vector?.type, 'dbrequest-get-record type').toBe('DbRequest');
    expect(vector?.variant, 'dbrequest-get-record variant').toBe('get_record');
    expect(vector!.hex).toBe('81168500a364623001a46d61696e02a5757365727303c410' + '07'.repeat(16)
      + '049192a46d61696ec410000102030405060708090a0b0c0d0e0f');
    expect(vector!.hex.length).toBe(132);
    const key = new Uint8Array(16).fill(0x07);
    const incarnation = new Uint8Array([0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f]);
    const decoded = decodeDbRequest(bytesOfHex(vector!.hex));
    expect(decoded['op']).toBe('get_record');
    expect(decoded['db']).toBe('db0');
    expect(decoded['repo']).toBe('main');
    expect(decoded['table']).toBe('users');
    expect(decoded['key']).toEqual(key);
    expect(decoded['scopes']).toEqual([{ repo: 'main', incarnation }]);
    expect(hexOf(encodeDbRequest({
      op: 'get_record', db: 'db0', repo: 'main', table: 'users', key,
      scopes: [{ repo: 'main', incarnation }],
    }))).toBe(vector!.hex);
  });

  it('the dbresponse-tx-committed vector keeps the oracle bytes and round trips through the root codec', () => {
    // Hand-derived from `converted/roots_side/response_tests.rs` lines
    // 283-289 (TxCommitted { transaction: TransactionInfo::committed(1, 41,
    // 42, true) }): 81 11 (root map {17:}), 81 00 (the payload map {0:}),
    // 86 (TransactionInfo map6), 00 01 (tx_id), 01 00 (status = the numeric
    // TransactionStatus outcome 0 = committed — transaction_info.rs struct
    // field doc; the adapter maps it to the label 'committed'), 05 29
    // (snapshot 41), 06 2a (commit 42), 07 c3 (materialized TRUE still
    // serialized), 08 00 (Visible bare id). Recount #1: 2 + 1 + 1 + 13 = 17
    // bytes. Recount #2: 34 hex digits, even.
    const vector = vectors.find((candidate) => candidate.name === 'dbresponse-tx-committed');
    expect(vector?.type, 'dbresponse-tx-committed type').toBe('DbResponse');
    expect(vector?.variant, 'dbresponse-tx-committed variant').toBe('tx_committed');
    expect(vector!.hex).toBe('8111810086000101000529062a07c30800');
    expect(vector!.hex.length).toBe(34);
    const decoded = decodeDbResponse(bytesOfHex(vector!.hex));
    expect(decoded['kind']).toBe('tx_committed');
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
    expect(hexOf(encodeDbResponse(decoded))).toBe(vector!.hex);
  });
});

describe('numeric-fktsraw: QueryResult.value is decoded raw (task #2342 residual)', () => {
  const DEPTH = sliceDepthBudget();

  it('a raw value with integer map keys decodes as the generic wire tree and round-trips byte for byte', () => {
    // QueryResult {records: [], value: {0: "a", 7: 1}}:
    // 82 (map2) | 01 90 (records=[]) | 04 82 00 a1 61 07 01 (value map2, integer keys) = 10 bytes.
    const hex = '820190048200a1610701';
    expect(hex.length).toBe(20);
    const decoded = readSliceValue(new StrictReader(bytesOfHex(hex)), 'QueryResult', DEPTH) as Record<string, unknown>;
    expect(decoded['records']).toEqual([]);
    expect(decoded['value']).toEqual({
      entries: [
        { key: 0, value: 'a' },
        { key: 7, value: 1 },
      ],
    });
    const writer = new WireWriter();
    writeSliceValue(writer, 'QueryResult', decoded, DEPTH);
    expect(hexOf(writer.finish())).toBe(hex);
  });

  it('refuses a signed-integer map-key marker in the value subtree with the decode class', () => {
    // QueryResult {records: [], value: {<int8 7>: 1}}: key marker d0 07 is
    // signed and refused by raw_value.rs (`in_key`); value positions keep
    // signed integers.
    const hex = '8201900481d00701';
    expect(hex.length).toBe(16);
    try {
      readSliceValue(new StrictReader(bytesOfHex(hex)), 'QueryResult', DEPTH);
      expect.unreachable('a signed map-key marker must be refused');
    } catch (error) {
      expect(error).toBeInstanceOf(WireStrictError);
      expect((error as WireStrictError).kind).toBe('decode');
    }
    // {value: {7: <int8 1>}}: the signed marker is in a VALUE position,
    // which raw_value.rs admits; it decodes to the canonical integer 1.
    const valueSigned = '820190048107d001';
    const decoded = readSliceValue(new StrictReader(bytesOfHex(valueSigned)), 'QueryResult', DEPTH) as Record<string, unknown>;
    expect(decoded['value']).toEqual({ entries: [{ key: 7, value: 1 }] });
  });

  it('accepts the named-lookalike value slot raw, exactly as grant_tests.rs accepts it', () => {
    // QueryResult {records: [], value: {"subscription_grant": true, "sources_count": 1}}
    // (grant_tests.rs NAMED_GRANT_HEX inside the numeric result carrier): the
    // generic reply decode preserves the named grant lookalike raw and never
    // interprets it.
    const valueHex = '82b2737562736372697074696f6e5f6772616e74c3ad736f75726365735f636f756e7401';
    const hex = `82019004${valueHex}`;
    const decoded = readSliceValue(new StrictReader(bytesOfHex(hex)), 'QueryResult', DEPTH) as Record<string, unknown>;
    expect(decoded['value']).toEqual({
      entries: [
        { key: 'subscription_grant', value: true },
        { key: 'sources_count', value: 1 },
      ],
    });
    const writer = new WireWriter();
    writeSliceValue(writer, 'QueryResult', decoded, DEPTH);
    expect(hexOf(writer.finish())).toBe(hex);
  });
});
