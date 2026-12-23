/**
 * Round C4k vectors are backed by the exact numeric literals in the converted
 * Rust oracles. `Select`/`SelectItem` are pinned inside ReadQuery, Temporal's
 * Latest and AsOf forms are pinned, and standalone `At` version/timestamp zero
 * cases are pinned by at_tests.rs. QueryRecord's Direct/Inserted/IdBytes
 * slots are pinned by query_record_tests.rs; Big/Dec/Set remain enumerated
 * unpinned forms. The remainder ReadQuery/QueryResult/DDL names correspond to
 * their exact shared vector literals.
 */

import type { NestedAcceptRow } from '../../../ids/__tests__/standalone-c4-vectors.js';

/** The total 21-member named form of `FieldRuleDto` (absent `None`/`false`
 * members are `null`/`false`). */
function rule(overrides: Readonly<Record<string, unknown>>): Readonly<Record<string, unknown>> {
  return {
    path: null, type: null, keyset_safe: false, required: null, nullable: null,
    unsigned: null, min: null, max: null, len: null, max_len: null, min_len: null,
    one_of: null, default: null, array_of: null, scalar: null, format: null,
    compare: null, foreign_key: null, unique: null, auto_now: false,
    auto_now_add: false, ...overrides,
  };
}

  /** Standalone FieldRuleDto frames plus pinned ReadQuery/QueryResult,
   * DDL, Temporal/At and QueryRecord forms, all backed by exact oracle bytes. */
export const C4K_NESTED_ACCEPT_VECTORS: ReadonlyArray<NestedAcceptRow> = [
  // field-rule-full-numeric (80 bytes): map16 de 00 15, all 21 ids with
  // NUMERIC paths (fixarray field ids) — the single Rust-authoritative
  // FieldRuleDto accept row (the old minimal/simple/keyset-min rows are
  // retired; the shared JSON row IS the production frame).
  { name: 'field-rule-full-numeric', type: 'FieldRuleDto', expected: rule({
      path: [1], type: 'int', keyset_safe: true, required: true, nullable: false,
      unsigned: true, min: { variant: 'Int', '0': 5 }, max: { variant: 'Int', '0': 9 },
      len: 3, max_len: 7, min_len: 1, one_of: [1, 'x'],
      default: { variant: 'Int', value: 42 }, array_of: 'int', scalar: 's',
      format: 'uuid', compare: { other: [2], op: '>' },
      foreign_key: { ref_table: 't', ref_field: [3], on_delete: 'restrict', on_update: 'no_action' },
      unique: true, auto_now: true, auto_now_add: true }) },
  { name: 'select-all', type: 'Select', expected: { items: ['all'], distinct: false } },
  { name: 'select-field-alias-distinct', type: 'Select', expected: {
      items: [{ variant: 'field', path: [1], alias: 0 }], distinct: true } },
  { name: 'select-expr-field', type: 'SelectExpr', expected: { variant: 'field', path: [1] } },
  { name: 'temporal-latest', type: 'Temporal', expected: 'latest' },
  // Standalone Temporal::Latest/AsOf and At boundary vectors. Exact names and
  // expectations are backed by temporal_tests.rs / at_tests.rs.
  { name: 'at-timestamp-zero', type: 'At', expected: { variant: 'timestamp', '0': 0 } },
  { name: 'at-version-zero', type: 'At', expected: { variant: 'version', '0': 0 } },
  // ── Round C4k REMAINDER (oracle branch f1ec38025): the admitted read/DDL
  // structs and the `Temporal` ext enum; every hex below is the exact
  // NUMERIC golden of its converted oracle (read_query_tests.rs 21-432,
  // query_result_tests.rs 44-279, ddl_ops_side/*_op_tests.rs); the
  // `expected` values are the exact TS named forms `readSliceValue`
  // produces and `writeSliceValue` re-encodes canonically.

  /** One normalized QueryResult named form (skipped members null/false). */
  // readquery-smallest: fixmap(2) {0: {0:"main", 1:"users"} (repo table
  // ref), 1: Select::all()}; every skipped member absent.
  { name: 'readquery-smallest', type: 'ReadQuery', expected: query({
      from: { repo: 'main', table: 'users' }, select: { items: ['all'], distinct: false } }) },
  // readquery-nested-cond: fixmap(3) + the `eq` filter whose
  // VALUE is the `Cond` expression (read_query_tests.rs NUMERIC lines
  // 41-49; the hand decode of the hex pins the Filter variant id 0 = `eq`
  // wrapping the FilterValue id 11 `Cond{if, then, else}`).
  { name: 'readquery-nested-cond', type: 'ReadQuery', expected: query({
      from: { repo: 'main', table: 'users' }, select: { items: ['all'], distinct: false },
      where: { variant: 'eq', field: [1n], value: { variant: 'Cond', cond: {
        if: { variant: 'is_null', field: [2n] },
        then: { variant: 'String', value: 'ready' },
        else: { variant: 'Null' } } } } }) },
  // readquery-full: repo table ref, all-select and LimitOffset pagination
  // (the Rust FULL numeric oracle, numeric form).
  { name: 'readquery-full', type: 'ReadQuery', expected: query({
      from: { repo: 'hot', table: 'users' },
      select: { items: ['all'], distinct: false },
      pagination: { variant: 'LimitOffset', limit: 5, offset: 10 } }) },
  // temporal-as-of (7 bytes): the Temporal ext enum standalone
  // (`AsOf { at: Version(9) }`; the FULL golden's temporal member frame is
  // 8 bytes including the leading 0x07 ext-type key).
  { name: 'temporal-as-of', type: 'Temporal', expected: { variant: 'as_of', at: { variant: 'version', '0': 9 } } },
  // queryresult-empty (3 bytes): fixmap(1) {1: []} — `records` is ALWAYS
  // written, every other member is skipped (query_result_tests.rs 44-52).
  { name: 'queryresult-empty', type: 'QueryResult', expected: result({}) },
  // queryresult-rows (14 bytes): {1: [tag-24 rows]} — the numeric row
  // records decode through the QueryRecord adapter (`{rowKind, value}`).
  { name: 'queryresult-rows', type: 'QueryResult', expected: result({
      records: [{ rowKind: 'result', value: 7 }, { rowKind: 'result', value: 'x' }] }) },
  // queryresult-full (127 bytes): all eleven members (query_result_tests.rs
  // FULL_NUMERIC lines 165-214). Second recount: 254 hex digits, even.
  { name: 'queryresult-full', type: 'QueryResult', expected: result({
      receipt: { tx_id: 9n, status: 'committed', reason: null, abort_code: null, error: null,
        snapshot_version: 4n, commit_version: 5n, materialized: true, visibility: 'visible' },
      records: [{ rowKind: 'result', value: 7 }, { rowKind: 'result', value: 'x' }],
      stats: { index_used: 'idx', records_scanned: 10, records_returned: 2, execution_time_us: 3 },
      pagination: { total_count: 4, total_pages: 1, current_page: 1, page_size: 2, has_next: true, has_prev: false },
      value: 'answer',
      explain: { plan_type: 'IndexScan', index_used: 'i3', estimated_rows: 11 },
      skipped: true, versions: [3, 4],
      corrupt_records: [{ table: 't', id: '1111111111111111' }],
      op_id: '1111111111111111',
      ddl_status: { variant: 'succeeded', completed_at: 7 } }) },
  // queryresult-reflective-key (12 bytes): the production frame
  // `82019004c7050292cd012c07` pins records [] (always written) plus the
  // value EXT frame (the reflective-key `(u64, FieldId)` tuple) — the
  // shared JSON row carries exactly these bytes.
  { name: 'queryresult-reflective-key', type: 'QueryResult', expected: result({
      value: { extType: 2, data: new Uint8Array([0x92, 0xcd, 0x01, 0x2c, 0x07]) } }) },
  // add-schema-rule-full (35 bytes): fixmap(3) over the pinned SIMPLE
  // FieldRuleDto (add_schema_rule_op_tests.rs NUMERIC lines 27-42).
  { name: 'add-schema-rule-full', type: 'AddSchemaRuleOp', expected: {
      add_schema_rule: 'users', repo: 'main',
      rule: rule({ path: [1], type: 'string', required: true, min_len: 2 }) } },
  // create-table-minimal (10 bytes): fixmap(2) {0: "t", 1: "main"} — `repo`
  // has a deserialize default but NO skip attr, so it is ALWAYS written
  // (create_table_op_tests.rs MINIMAL_NUMERIC lines 46-53).
  { name: 'create-table-minimal', type: 'CreateTableOp', expected: {
      create_table: 't', repo: 'main', if_not_exists: false, retention: null, schema: null } },
  // create-table-full (45 bytes): fixmap(5), all five members
  // (create_table_op_tests.rs FULL_NUMERIC lines 96-124).
  { name: 'create-table-full', type: 'CreateTableOp', expected: {
      create_table: 'users', repo: 'hot', if_not_exists: true,
      retention: { max_age_secs: 3600, max_count: 0, min_count: null },
      schema: [rule({ path: [1], type: 'string', required: true, min_len: 2 })] } },
  // set-table-schema-minimal (16 bytes): fixmap(3) with the empty schema
  // array and the skipped `expected_version` (set_table_schema_op_tests.rs
  // MINIMAL_NUMERIC lines 26-36).
  { name: 'set-table-schema-minimal', type: 'SetTableSchemaOp', expected: {
      set_table_schema: 'users', repo: 'main', schema: [], expected_version: null } },
  // set-table-schema-full (38 bytes): fixmap(4), all four members
  // (set_table_schema_op_tests.rs FULL_NUMERIC lines 52-70).
  { name: 'set-table-schema-full', type: 'SetTableSchemaOp', expected: {
      set_table_schema: 'users', repo: 'main',
      schema: [rule({ path: [1], type: 'string', required: true, min_len: 2 })],
      expected_version: 3 } },
];

/** The skipped-member defaults of a `ReadQuery` named form (the pinned
 * predicates fill `pagination`/`temporal` and the `is_false` bools). */
function query(overrides: Readonly<Record<string, unknown>>): Readonly<Record<string, unknown>> {
  return {
    from: null, select: null, where: null, group_by: null, order_by: null,
    pagination: 'None', count_total: false, temporal: 'latest', with_version: false,
    explain: false, ...overrides,
  };
}

/** The skipped-member defaults of a `QueryResult` named form (`records`
 * is REQUIRED and always present; `corrupt_records` is skip-empty). */
function result(overrides: Readonly<Record<string, unknown>>): Readonly<Record<string, unknown>> {
  return {
    receipt: null, records: [], stats: null, pagination: null, value: null,
    explain: null, skipped: false, versions: null, corrupt_records: [],
    op_id: null, ddl_status: null, ...overrides,
  };
}
