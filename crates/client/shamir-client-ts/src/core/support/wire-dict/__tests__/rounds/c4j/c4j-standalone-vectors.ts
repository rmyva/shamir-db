/**
 * Round C4j (task #2137) standalone accept vectors — the operand-bearing
 * write ops (`InsertOp`, `UpdateOp`, `SetOp`), their select projection
 * (`UpdateSelect`/`UpdateReturnMode`), the status request payload
 * (`SchemaMigrationStatusRequest`) and the two data terminals
 * (`QueryValue`, `InsertedRecord`), DATA ONLY.
 *
 * Every `hex` is an exact Rust oracle literal:
 * - `insertop-values`: `execute_oracle_tests.rs` ENTRY_I_NUMERIC (lines
 *   330-333) bytes 3.., asserted inside frame A (lines 618-632);
 * - `update-select-*`: `update_op_tests.rs` UPDATE_SELECT (lines 49-56,
 *   the `82 00 01 01 91 a1 "a"` member value), UPDATE_DEFAULTS (lines
 *   60-72, the `81 00 00` member value) and UPDATE_UNCHANGED (lines 74-81,
 *   the `81 00 02` member value);
 * - `update-return-mode-*`: the bare unit ids inside the same three
 *   goldens (`{0: 00}`, `{0: 01}`, `{0: 02}`; ops/write/types.rs lines
 *   17-43);
 * - `schema-migration-status-request-canonical`: STATUS_NUMERIC
 *   (`schema_migration_admin_op_tests.rs` lines 158-163) bytes 2..;
 * - `query-value-*` / `setop-*` / `updateop-*` / `insertedrecord-*`: the
 *   data-terminal golden slots (`set_op_tests.rs` SET_PLAIN lines 17-19;
 *   `inserted_record_tests.rs` lines 28/45; `execute_oracle_tests.rs`
 *   line 511) and the pre-existing R-O1d shared vectors the round makes
 *   TypeScript-owned. The `query-value-bin-*` / `query-value-f64-*` frames
 *   follow from the converted Rust encoder itself — value.rs lines 69/73
 *   (`serialize_f64` → the `cb` float64 form; `serialize_bytes` → the bin
 *   form) with `visit_f64`/`visit_bytes` (lines 201-216) — and their exact
 *   bytes are enforced by the shared Rust vector test, which re-encodes
 *   every row with the REAL `Value::to_bytes` encoder.
 * The Rust vector test re-encodes every row with the REAL `wire_encode`;
 * the roundtrip logic lives in `c4j-controls.test.ts` and the adapter
 * controls in `c4j-adapters.test.ts`.
 */

import type { NestedAcceptRow } from '../../../ids/__tests__/standalone-c4-vectors.js';

/** The default-repo TableRef named form (a bare string on the wire). */
const USERS = { repo: 'main', table: 'users' } as const;

/** One normalized QueryValue map (the adapter's named form). */
function qvMap(entries: ReadonlyArray<readonly [string, unknown]>): unknown {
  return {
    entries: entries.map(([key, value]) => ({ key, value })),
  };
}

/** The 20 round-C4j standalone frames. */
export const C4J_NESTED_ACCEPT_VECTORS: ReadonlyArray<NestedAcceptRow> = [
  // Recount (1 byte): the bare nil marker IS the whole frame
  // (execute_oracle_tests.rs line 511: `id = QueryValue::Null` = c0).
  { name: 'query-value-null', type: 'QueryValue', expected: null },
  // Recount (1 byte): positive fixint 1 (inserted_record_tests.rs line 45).
  { name: 'query-value-int-one', type: 'QueryValue', expected: 1 },
  // Recount (3 bytes): a1 = fixstr(1), "k" (set_op_tests.rs SET_PLAIN key
  // slot, lines 17-19). Second recount: 6 hex digits, even.
  { name: 'query-value-str-k', type: 'QueryValue', expected: 'k' },
  // Recount (7 bytes): 81 = fixmap(1), a3 = fixstr(3), "qty" (3), 01.
  // 1 + 1 + 3 + 1 = 7. Second recount: 14 hex digits, even.
  { name: 'query-value-map-qty', type: 'QueryValue', expected: qvMap([['qty', 1]]) },
  // Recount (5 bytes): c4 = bin8(3), 01 02 03 — `Bin(vec![1, 2, 3])` via
  // `serialize_bytes` (value.rs line 73; the shared Rust vector test
  // re-encodes with the real encoder). Second recount: 10 hex digits, even.
  { name: 'query-value-bin-010203', type: 'QueryValue', expected: Uint8Array.of(1, 2, 3) },
  // Recount (9 bytes): cb = float64, 1.5 = 0x3ff8000000000000 — `F64(1.5)`
  // via `serialize_f64` (value.rs line 69); the reader keeps the boxed
  // `{ f64 }` named form so the 0xcb marker survives. Second recount: 18
  // hex digits, even.
  { name: 'query-value-f64-1-5', type: 'QueryValue', expected: { f64: 1.5 } },
  // Recount (16 bytes): 82 = fixmap(2); [00 + a5 "users" = 7] (default-repo
  // TableRef bare string); [01 + 91 81 a3 "qty" 01 = 8] (values array).
  // Members 2 (records_idmsgpack, skip-empty), 3 (select, skip-None) and
  // 4 (on_conflict, skip-None — round 373) are ABSENT (holes). 1 + 7 + 8 = 16.
  // Second recount: 32 hex digits.
  { name: 'insertop-records-idmsgpack', type: 'InsertOp', expected: {
      insert_into: USERS,
      records_idmsgpack: [new Uint8Array([0x81, 0xc4, 0x01, 0x01, 0x07])],
      select: null,
      on_conflict: null,
    } },
  { name: 'insertop-returning-address', type: 'InsertOp', expected: {
      insert_into: USERS,
      records_idmsgpack: [new Uint8Array([0x81, 0xc4, 0x01, 0x01, 0x07])],
      select: { fields: [[17]] },
      on_conflict: null,
    } },
  // Recount (11 bytes): 82 = fixmap(2); [00 + a5 "users" = 7]; [02 + a1 "v"
  // = 3]. Ids 1 (where), 3 (select), 4 (expected_version) skipped.
  // (update_op_tests.rs UPDATE_MIN, lines 15-24.)
  { name: 'updateop-minimal', type: 'UpdateOp', expected: {
      update: USERS,
      where: null,
      set: 'v',
      select: null,
      expected_version: null,
    } },
  // Recount (19 bytes): 83; [00 + "users" = 7]; [02 + a1 "v" = 3];
  // [03 + 82 00 01 01 91 a1 "a" = 8]. (UPDATE_SELECT, lines 49-56.)
  { name: 'updateop-select', type: 'UpdateOp', expected: {
      update: USERS,
      where: null,
      set: 'v',
      select: { return_mode: 'changed', fields: [[1]] },
      expected_version: null,
    } },
  { name: 'updateop-map-field1-int1', type: 'UpdateOp', expected: {
      update: USERS,
      where: null,
      set: { entries: [{ key: 1n, value: 1 }] },
      select: null,
      expected_version: null,
    } },
  { name: 'updateop-executable-param-p', type: 'UpdateOp', expected: {
      update: USERS,
      where: null,
      set: { extType: 1, data: new Uint8Array([0x81, 0x0c, 0x81, 0x00, 0x01]) },
      select: null,
      expected_version: null,
    } },
  // Recount (18 bytes): 83; [00 + "users" = 7]; [01 + a1 "k" = 3];
  // [02 + 81 a3 "qty" 01 = 7]. (set_op_tests.rs SET_PLAIN, lines 17-19.)
  { name: 'setop-plain', type: 'SetOp', expected: {
      set: USERS,
      key: 'k',
      value: { entries: [{ key: 1n, value: 1 }] },
    } },
  // Recount (20 bytes): 83; [00 + "users" = 7]; [01 + 81 a2 "$x" 01 = 6];
  // [02 + 81 a2 "$y" 02 = 6]. `$` keys travel verbatim (SET_DOLLAR,
  // set_op_tests.rs lines 31-45).
  { name: 'setop-map-field1-int1', type: 'SetOp', expected: {
      set: USERS,
      key: { entries: [{ key: 1n, value: 1 }] },
      value: { entries: [{ key: 2n, value: 1 }] },
    } },
  { name: 'setop-map-field1-int2', type: 'SetOp', expected: {
      set: USERS,
      key: { entries: [{ key: 1n, value: 1 }] },
      value: { entries: [{ key: 2n, value: 2 }] },
    } },
  { name: 'setop-executable-param-p', type: 'SetOp', expected: {
      set: USERS,
      key: 'k',
      value: { extType: 1, data: new Uint8Array([0x81, 0x0c, 0x81, 0x00, 0x01]) },
    } },
  // Recount (7 bytes): 82 00 01 01 91 a1 "a" — {0: changed(1), 1: [[1]]}.
  // (UPDATE_SELECT member value, lines 49-56.) Second recount: 14 digits.
  { name: 'update-select-changed-fields', type: 'UpdateSelect', expected: {
      return_mode: 'changed',
      fields: [[1]],
    } },
  // Recount (3 bytes): 81 00 00 — {0: all(0)}; `fields` is skip-None.
  // (UPDATE_DEFAULTS member value, lines 60-72.)
  { name: 'update-select-all-mode', type: 'UpdateSelect', expected: {
      return_mode: 'all',
      fields: null,
    } },
  // Recount (3 bytes): 81 00 02 — {0: unchanged(2)}. (UPDATE_UNCHANGED
  // member value, lines 74-81.)
  { name: 'update-select-unchanged-mode', type: 'UpdateSelect', expected: {
      return_mode: 'unchanged',
      fields: null,
    } },
  // Recounts (1 byte each): the bare unit ids 00/01/02 inside the three
  // `select` goldens above ({0: 00}, {0: 01}, {0: 02}).
  { name: 'update-return-mode-all', type: 'UpdateReturnMode', expected: 'all' },
  { name: 'update-return-mode-changed', type: 'UpdateReturnMode', expected: 'changed' },
  { name: 'update-return-mode-unchanged', type: 'UpdateReturnMode', expected: 'unchanged' },
  // Recount (23 bytes): 82 = fixmap(2); [00 01] (protocol_version = 1);
  // [01 + 81 00 b0 + 16 x "1" = 19] (target = {0: base58 str16 of the
  // 16-zero RecordId}). STATUS_NUMERIC bytes 2.. (lines 158-163).
  // Second recount: 46 hex digits, even.
  { name: 'schema-migration-status-request-canonical', type: 'SchemaMigrationStatusRequest', expected: {
      protocol_version: 1,
      target: { database_identity: '1111111111111111' },
    } },
];
