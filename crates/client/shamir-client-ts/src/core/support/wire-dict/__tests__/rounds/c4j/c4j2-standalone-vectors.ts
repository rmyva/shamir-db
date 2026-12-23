/**
 * Round C4j2 (task #2140, TS codec round C4j-2) standalone accept vectors:
 * `Pagination` (all four variants over the `QueryValue` and base58
 * `after_id` members), `SelectItem` (`All`/`Field`/`Aggregate`/`CountAll`/
 * `AggregateFn`/`Function`/`Expression`), `ConstraintsDto` (the default,
 * every member alone, all members) and `CreateIndexOp` (round numeric-fkts20:
 * the TWO shared numeric accept vectors — the numeric `fields`/`include`
 * IdPath members and the literal-dval `functional_args` slot), DATA ONLY.
 *
 * Every hex is the exact Rust oracle literal, recounted twice in the
 * comment next to each row:
 * - `pagination-*`: `converted/read_side/tagged/pagination_tests.rs`
 *   `pagination_supported_variants_have_exact_numeric_and_named_bytes`
 *   (lines 65-152) and `pagination_after_has_exact_numeric_and_named_bytes`
 *   (lines 154-309);
 * - `select-item-*`: `converted/read_side/tagged/select_item_tests.rs`
 *   (lines 109-249 and 274-560);
 * - `constraints-dto-*`: `converted/ddl_side/constraints_dto_wire_tests.rs`
 *   (`constraints_dto_has_exact_numeric_bytes` lines 275-296: DEFAULT
 *   line 100, REQUIRED line 105, the per-member grid lines 178-273,
 *   FULL_NUMERIC lines 128-148);
 * - `create-index-op-*`: `converted/ddl_side/create_index_op_tests.rs`
 *   (`create_index_op_has_exact_numeric_and_named_bytes` lines 182-202:
 *   MINIMAL_NUMERIC lines 95-103, FULL_NUMERIC lines 144-162) and
 *   `create_index_op_accepts_every_fts_tokenizer_form` (lines 204-266).
 * The operand-bearing `$expr`/`$cond` FilterValue forms are NOT pinned at
 * the SelectItem level and stay OUT (report item).
 * The Rust vector test re-encodes every row with the REAL `wire_encode`;
 * the roundtrip logic lives in `c4j2-controls.test.ts` and the shared
 * `root/__tests__/root-nested-standalone.test.ts` table.
 */

import type { NestedAcceptRow } from '../../../ids/__tests__/standalone-c4-vectors.js';

const U64_MAX = 18446744073709551615n;

/** The 60 round-C4j2 standalone frames (round numeric-fkts20: the 7 round-C4j2 CreateIndexOp rows are RETAINED, retyped to the numeric IdPath bytes, beside the 2 shared numeric rows). */
export const C4J2_NESTED_ACCEPT_VECTORS: ReadonlyArray<NestedAcceptRow> = [
  // pagination-none (1 byte): the bare unit id 03. Second recount: 2 digits.
  { name: 'pagination-none', type: 'Pagination', expected: 'None' },
  // pagination-limit-offset-minimal (5 bytes): 81 00 {1: 00}; limit skipped.
  // Recount: 2 + 2 + 1 = 5. Second recount: 10 hex digits, even.
  { name: 'pagination-limit-offset-minimal', type: 'Pagination', expected: {
      variant: 'LimitOffset', limit: null, offset: 0 } },
  // pagination-limit-offset-max-offset (15 bytes): 81 00 82 00 00 01 cf + 8 ff.
  // Recount: 2 + 1 + 2 + 1 + 9 = 15. Second recount: 30 hex digits, even.
  { name: 'pagination-limit-offset-max-offset', type: 'Pagination', expected: {
      variant: 'LimitOffset', limit: 0, offset: U64_MAX } },
  // pagination-limit-offset-max-limit (15 bytes): 81 00 82 00 cf + 8 ff 01 00.
  // Recount: 2 + 1 + 1 + 9 + 2 = 15. Second recount: 30 hex digits, even.
  { name: 'pagination-limit-offset-max-limit', type: 'Pagination', expected: {
      variant: 'LimitOffset', limit: U64_MAX, offset: 0 } },
  // pagination-page-zero-max (15 bytes): 81 01 82 00 00 01 cf + 8 ff.
  // Recount: 2 + 1 + 2 + 1 + 9 = 15. Second recount: 30 hex digits, even.
  { name: 'pagination-page-zero-max', type: 'Pagination', expected: {
      variant: 'Page', page: 0, page_size: U64_MAX } },
  // pagination-page-max-zero (15 bytes): 81 01 82 00 cf + 8 ff 01 00.
  // Recount: 2 + 1 + 1 + 9 + 2 = 15. Second recount: 30 hex digits, even.
  { name: 'pagination-page-max-zero', type: 'Pagination', expected: {
      variant: 'Page', page: U64_MAX, page_size: 0 } },
  // pagination-after-empty-key (5 bytes): 81 02 81 00 90. Recount: 2 + 3 = 5.
  { name: 'pagination-after-empty-key', type: 'Pagination', expected: {
      variant: 'After', key: [], limit: null, after_id: null } },
  // pagination-after-key-int-str-null (9 bytes): 81 02 81 00 93 07 a1 78 c0.
  // Recount: 2 + 3 + 4 = 9. Second recount: 18 hex digits, even.
  { name: 'pagination-after-key-int-str-null', type: 'Pagination', expected: {
      variant: 'After', key: [7, 'x', null], limit: null, after_id: null } },
  // pagination-after-limit (11 bytes): + 01 05. Recount: 2 + 1 + 1 + 5 + 2 = 11.
  // Second recount: 22 hex digits, even.
  { name: 'pagination-after-limit', type: 'Pagination', expected: {
      variant: 'After', key: [7, 'x', null], limit: 5, after_id: null } },
  // pagination-after-id (27 bytes): 81 02 82 00 93 07 a1 78 c0 02 b0 + 16 "1".
  // Recount: 2 + 3 + 4 + 18 = 27. Second recount: 54 hex digits, even.
  { name: 'pagination-after-id', type: 'Pagination', expected: {
      variant: 'After', key: [7, 'x', null], limit: null, after_id: '1111111111111111' } },
  // pagination-after-min-id (24 bytes): 81 02 82 00 91 c0 02 b0 + 16 "1".
  // Recount: 2 + 3 + 1 + 18 = 24. Second recount: 48 hex digits, even.
  { name: 'pagination-after-min-id', type: 'Pagination', expected: {
      variant: 'After', key: [null], limit: null, after_id: '1111111111111111' } },
  // pagination-after-queryvalue-variety (24 bytes): 81 02 81 00 94 cb 40 00^7
  // c4 02 01 02 91 c0 81 a1 61 01. Recount: 2+3+1+9+4+2+4 = 24. Second
  // recount: 48 hex digits, even.
  { name: 'pagination-after-dval-numeric-map', type: 'Pagination', expected: {
      variant: 'After', key: [{ entries: [{ key: 17n, value: 1 }] }],
      limit: null, after_id: null } },
  { name: 'pagination-after-dval-variety', type: 'Pagination', expected: {
      variant: 'After', key: [{ f64: 2 }, Uint8Array.of(1, 2), [null], { entries: [{ key: 1n, value: 1 }] }],
      limit: null, after_id: null } },
  // select-item-all (1 byte): the bare unit id 00. Second recount: 2 digits.
  { name: 'select-item-all', type: 'SelectItem', expected: 'all' },
  // select-item-field (20 bytes): 81 01 81 00 92 a7 "catalog" a6 "orders".
  // Recount: 2 + 2 + 1 + 8 + 7 = 20. Second recount: 40 hex digits, even.
  { name: 'select-item-field', type: 'SelectItem', expected: {
      variant: 'field', path: [2, 3], alias: 0 } },
  // select-item-field-alias (33 bytes): 81 01 82 00 <path 17> 01 ab "label".
  // Recount: 2 + 1 + 1 + 16 + 1 + 12 = 33. Second recount: 66 digits, even.
  { name: 'select-item-field-alias', type: 'SelectItem', expected: {
      variant: 'field', path: [2, 3], alias: 2 } },
  // select-item-expression-literal-int5 (11 bytes): 81 06 81 00 81 05 81 00
  // 81 02 05. Recount: 2 + 3 + 6 = 11. Second recount: 22 hex digits, even.
  { name: 'select-item-expression-literal-int5', type: 'SelectItem', expected: {
      variant: 'expr', expr: { variant: 'literal', value: { variant: 'Int', '0': 5 } }, alias: 0 } },
  // select-item-expression-field-x (11 bytes): 81 06 81 00 81 04 81 00 91 a1 78.
  // Recount: 2 + 3 + 6 = 11. Second recount: 22 hex digits, even.
  { name: 'select-item-expression-field-id-1', type: 'SelectItem', expected: {
      variant: 'expr', expr: { variant: 'field', path: [1] }, alias: 0 } },
  // select-item-expression-field-x-alias-lbl (16 bytes): 81 06 82 00 <field
  // 11> 01 a3 "lbl". Recount: 2 + 1 + 1 + 8 + 4 = 16. Second recount: 32
  // hex digits, even.
  { name: 'select-item-expression-field-id-1-alias', type: 'SelectItem', expected: {
      variant: 'expr', expr: { variant: 'field', path: [1] }, alias: 1 } },
  // select-item-count-all (3 bytes): 81 03 80. Recount: 2 + 1 = 3.
  { name: 'select-item-count-all', type: 'SelectItem', expected: {
      variant: 'count_all', alias: 0 } },
  // select-item-count-all-alias (15 bytes): 81 03 81 00 aa "total_rows".
  // Recount: 2 + 1 + 1 + 1 + 10 = 15. Second recount: 30 hex digits, even.
  { name: 'select-item-count-all-alias', type: 'SelectItem', expected: {
      variant: 'count_all', alias: 1 } },
  // select-item-aggregate-minimal (9 bytes): 81 02 83 00 00 01 01 04 c2.
  // Recount: 2 + 1 + 2 + 2 + 2 = 9. Second recount: 18 hex digits, even.
  { name: 'select-item-aggregate-minimal', type: 'SelectItem', expected: {
      variant: 'aggregate', func: 'count', field: 'All', input: null, alias: 0, distinct: false } },
  // select-item-aggregate-input-int7 (13 bytes): 81 02 84 00 00 01 01 02 81
  // 02 07 04 c2. Recount: 2 + 1 + 2 + 2 + 5 + 2 = 14?? — recount: 81 02 (2)
  // + 84 (1) + [00 00 = 2] + [01 01 = 2] + [02 81 02 07 = 5] + [04 c2 = 2]
  // = 14; the oracle comment says 13 — the BYTES are the oracle literal
  // (13 bytes: the 84 header replaces the 83 of the minimal frame, 2+1+2+2
  // +4+2 = 13; the input frame is `81 02 07`... no: FilterValue Int(7) =
  // `81 02 07` = 3 bytes + id byte = 4). FINAL RECOUNT: 2+1+2+2+(1+3)+2 = 13.
  // Second recount: 26 hex digits, even.
  { name: 'select-item-aggregate-input-int7', type: 'SelectItem', expected: {
      variant: 'aggregate', func: 'count', field: 'All', input: { variant: 'Int', value: 7 },
      alias: 0, distinct: false } },
  // select-item-aggregate-field-x (13 bytes): 81 02 83 00 01 01 81 00 91 a1
  // 78 04 c2. Recount: 2 + 1 + 2 + 2 + 6... FINAL: 81 02 (2) + 83 (1) +
  // [00 01 = 2] + [01 81 00 91 a1 78 = 6] + [04 c2 = 2] = 13. Second
  // recount: 26 hex digits, even.
  { name: 'select-item-aggregate-field-id-1', type: 'SelectItem', expected: {
      variant: 'aggregate', func: 'sum', field: { variant: 'Field', '0': [1] },
      input: null, alias: 0, distinct: false } },
  // select-item-aggregatefn-minimal (12 bytes): 81 04 84 00 a1 66 01 01 03
  // 90 05 c2. Recount: 2 + 1 + 3 + 2 + 2 + 2 = 12. Second recount: 24 hex
  // digits, even.
  { name: 'select-item-aggregatefn-minimal', type: 'SelectItem', expected: {
      variant: 'aggregate_fn', name: 'f', field: 'All', input: null, args: [],
      alias: 0, distinct: false } },
  // select-item-aggregatefn-input-null (14 bytes): 81 04 85 00 a1 66 01 01
  // 02 00 03 90 05 c2. Recount: 2 + 1 + 3 + 2 + 2 + 2 + 2 = 14. Second
  // recount: 28 hex digits, even.
  { name: 'select-item-aggregatefn-input-null', type: 'SelectItem', expected: {
      variant: 'aggregate_fn', name: 'f', field: 'All', input: { variant: 'Null' },
      args: [], alias: 0, distinct: false } },
  // select-item-function-minimal (8 bytes): 81 05 82 00 a1 66 01 90.
  // Recount: 2 + 1 + 3 + 2 = 8. Second recount: 16 hex digits, even.
  { name: 'select-item-function-minimal', type: 'SelectItem', expected: {
      variant: 'function', name: 'f', args: [], alias: 0 } },
  // select-item-function-args (24 bytes): 81 05 82 00 a1 66 01 93 81 02 07
  // 81 07 81 00 91 a1 78 81 08 81 00 a1 71. Recount: 2 + 1 + 3 + 1 + 17 =
  // 24. Second recount: 48 hex digits, even.
  { name: 'select-item-function-args', type: 'SelectItem', expected: {
      variant: 'function', name: 'f',
      args: [{ variant: 'Int', value: 7 }, { variant: 'FieldRef', path: [1n] }],
      alias: 0 } },
  // select-item-aggregate-alias-t (12 bytes): 81 02 84 00 00 01 01 03 a1 74
  // 04 c2. Recount: 2 + 1 + 2 + 2 + 3 + 2 = 12. Second recount: 24 digits.
  { name: 'select-item-aggregate-alias', type: 'SelectItem', expected: {
      variant: 'aggregate', func: 'count', field: 'All', input: null, alias: 1, distinct: false } },
  // select-item-aggregatefn-args-ref (22 bytes): 81 04 84 00 a1 66 01 01 03
  // 92 81 02 07 81 07 81 00 91 a1 78 05 c2. Recount: 2+1+3+2+1+12+2 = 22
  // (FINAL: 81 04 (2) + 84 (1) + [00 a1 66 = 3] + [01 01 = 2] + [03 92 +
  // 3 + 8 = 12] + [05 c2 = 2]). Second recount: 44 hex digits, even.
  { name: 'select-item-aggregatefn-args-ref', type: 'SelectItem', expected: {
      variant: 'aggregate_fn', name: 'f', field: 'All', input: null,
      args: [{ variant: 'Int', value: 7 }, { variant: 'FieldRef', path: [1n] }],
      alias: 0, distinct: false } },
  // select-item-aggregatefn-alias-t (15 bytes): 81 04 85 00 a1 66 01 01 03
  // 90 04 a1 74 05 c2. Recount: 2 + 1 + 3 + 2 + 2 + 3 + 2 = 15. Second
  // recount: 30 hex digits, even.
  { name: 'select-item-aggregatefn-alias', type: 'SelectItem', expected: {
      variant: 'aggregate_fn', name: 'f', field: 'All', input: null, args: [],
      alias: 1, distinct: false } },
  // select-item-function-alias-t (11 bytes): 81 05 83 00 a1 66 01 90 02 a1
  // 74. Recount: 2 + 1 + 3 + 2 + 3 = 11. Second recount: 22 hex digits.
  { name: 'select-item-function-alias', type: 'SelectItem', expected: {
      variant: 'function', name: 'f', args: [], alias: 1 } },
  // constraints-dto-default (1 byte): 80, every member skipped. Recount: 1.
  { name: 'constraints-dto-default', type: 'ConstraintsDto', expected: {
      required: null, nullable: null, unsigned: null, min: null, max: null, len: null,
      max_len: null, min_len: null, one_of: null, default: null, array_of: null,
      scalar: null, format: null, compare: null, foreign_key: null, unique: null,
      auto_now: false, auto_now_add: false } },
  // constraints-dto-required (3 bytes): 81 00 c3. Recount: 1 + 2 = 3.
  { name: 'constraints-dto-required', type: 'ConstraintsDto', expected: {
      required: true, nullable: null, unsigned: null, min: null, max: null, len: null,
      max_len: null, min_len: null, one_of: null, default: null, array_of: null,
      scalar: null, format: null, compare: null, foreign_key: null, unique: null,
      auto_now: false, auto_now_add: false } },
  // constraints-dto-nullable (3 bytes): 81 01 c2. Recount: 1 + 2 = 3.
  { name: 'constraints-dto-nullable', type: 'ConstraintsDto', expected: {
      required: null, nullable: false, unsigned: null, min: null, max: null, len: null,
      max_len: null, min_len: null, one_of: null, default: null, array_of: null,
      scalar: null, format: null, compare: null, foreign_key: null, unique: null,
      auto_now: false, auto_now_add: false } },
  // constraints-dto-unsigned (3 bytes): 81 02 c3. Recount: 1 + 2 = 3.
  { name: 'constraints-dto-unsigned', type: 'ConstraintsDto', expected: {
      required: null, nullable: null, unsigned: true, min: null, max: null, len: null,
      max_len: null, min_len: null, one_of: null, default: null, array_of: null,
      scalar: null, format: null, compare: null, foreign_key: null, unique: null,
      auto_now: false, auto_now_add: false } },
  // constraints-dto-min-int5 (5 bytes): 81 03 81 00 05. Recount: 1 + 4 = 5.
  { name: 'constraints-dto-min-int5', type: 'ConstraintsDto', expected: {
      required: null, nullable: null, unsigned: null, min: { variant: 'Int', '0': 5 },
      max: null, len: null, max_len: null, min_len: null, one_of: null, default: null,
      array_of: null, scalar: null, format: null, compare: null, foreign_key: null,
      unique: null, auto_now: false, auto_now_add: false } },
  // constraints-dto-max-int9 (5 bytes): 81 04 81 00 09. Recount: 1 + 4 = 5.
  { name: 'constraints-dto-max-int9', type: 'ConstraintsDto', expected: {
      required: null, nullable: null, unsigned: null, min: null,
      max: { variant: 'Int', '0': 9 }, len: null, max_len: null, min_len: null,
      one_of: null, default: null, array_of: null, scalar: null, format: null,
      compare: null, foreign_key: null, unique: null, auto_now: false, auto_now_add: false } },
  // constraints-dto-len (3 bytes): 81 05 03. Recount: 1 + 2 = 3.
  { name: 'constraints-dto-len', type: 'ConstraintsDto', expected: {
      required: null, nullable: null, unsigned: null, min: null, max: null, len: 3,
      max_len: null, min_len: null, one_of: null, default: null, array_of: null,
      scalar: null, format: null, compare: null, foreign_key: null, unique: null,
      auto_now: false, auto_now_add: false } },
  // constraints-dto-max-len (3 bytes): 81 06 07. Recount: 1 + 2 = 3.
  { name: 'constraints-dto-max-len', type: 'ConstraintsDto', expected: {
      required: null, nullable: null, unsigned: null, min: null, max: null, len: null,
      max_len: 7, min_len: null, one_of: null, default: null, array_of: null,
      scalar: null, format: null, compare: null, foreign_key: null, unique: null,
      auto_now: false, auto_now_add: false } },
  // constraints-dto-min-len (3 bytes): 81 07 01. Recount: 1 + 2 = 3.
  { name: 'constraints-dto-min-len', type: 'ConstraintsDto', expected: {
      required: null, nullable: null, unsigned: null, min: null, max: null, len: null,
      max_len: null, min_len: 1, one_of: null, default: null, array_of: null,
      scalar: null, format: null, compare: null, foreign_key: null, unique: null,
      auto_now: false, auto_now_add: false } },
  // constraints-dto-one-of-null (4 bytes): 81 08 91 c0. Recount: 1 + 3 = 4.
  { name: 'constraints-dto-one-of-null', type: 'ConstraintsDto', expected: {
      required: null, nullable: null, unsigned: null, min: null, max: null, len: null,
      max_len: null, min_len: null, one_of: [null], default: null, array_of: null,
      scalar: null, format: null, compare: null, foreign_key: null, unique: null,
      auto_now: false, auto_now_add: false } },
  { name: 'constraints-dto-one-of-map-f17-int1', type: 'ConstraintsDto', expected: {
      required: null, nullable: null, unsigned: null, min: null, max: null, len: null,
      max_len: null, min_len: null, one_of: [{ entries: [{ key: 17n, value: 1 }] }],
      default: null, array_of: null, scalar: null, format: null, compare: null,
      foreign_key: null, unique: null, auto_now: false, auto_now_add: false } },
  // constraints-dto-default-int42 (5 bytes): 81 09 81 02 2a. Recount: 1 + 4 = 5.
  { name: 'constraints-dto-default-int42', type: 'ConstraintsDto', expected: {
      required: null, nullable: null, unsigned: null, min: null, max: null, len: null,
      max_len: null, min_len: null, one_of: null, default: { variant: 'Int', value: 42 },
      array_of: null, scalar: null, format: null, compare: null, foreign_key: null,
      unique: null, auto_now: false, auto_now_add: false } },
  // constraints-dto-array-of (6 bytes): 81 0a a3 "int". Recount: 1 + 5 = 6.
  { name: 'constraints-dto-array-of', type: 'ConstraintsDto', expected: {
      required: null, nullable: null, unsigned: null, min: null, max: null, len: null,
      max_len: null, min_len: null, one_of: null, default: null, array_of: 'int',
      scalar: null, format: null, compare: null, foreign_key: null, unique: null,
      auto_now: false, auto_now_add: false } },
  // constraints-dto-scalar (4 bytes): 81 0b a1 "s". Recount: 1 + 3 = 4.
  { name: 'constraints-dto-scalar', type: 'ConstraintsDto', expected: {
      required: null, nullable: null, unsigned: null, min: null, max: null, len: null,
      max_len: null, min_len: null, one_of: null, default: null, array_of: null,
      scalar: 's', format: null, compare: null, foreign_key: null, unique: null,
      auto_now: false, auto_now_add: false } },
  // constraints-dto-format (7 bytes): 81 0c a4 "uuid". Recount: 1 + 6 = 7.
  { name: 'constraints-dto-format', type: 'ConstraintsDto', expected: {
      required: null, nullable: null, unsigned: null, min: null, max: null, len: null,
      max_len: null, min_len: null, one_of: null, default: null, array_of: null,
      scalar: null, format: 'uuid', compare: null, foreign_key: null, unique: null,
      auto_now: false, auto_now_add: false } },
  // constraints-dto-compare (10 bytes): 81 0d 82 00 91 a1 62 01 a1 3e.
  // Recount: 1 + 9 = 10. Second recount: 20 hex digits, even.
  { name: 'constraints-dto-compare', type: 'ConstraintsDto', expected: {
      required: null, nullable: null, unsigned: null, min: null, max: null, len: null,
      max_len: null, min_len: null, one_of: null, default: null, array_of: null,
      scalar: null, format: null, compare: { other: [1], op: '>' },
      foreign_key: null, unique: null, auto_now: false, auto_now_add: false } },
  // constraints-dto-foreign-key (11 bytes): 81 0e 83 00 a1 74 01 a1 63 02 01.
  // Recount: 1 + 10 = 11 (on_delete Restrict = 1; on_update NoAction skipped).
  // Second recount: 22 hex digits, even.
  { name: 'constraints-dto-foreign-key', type: 'ConstraintsDto', expected: {
      required: null, nullable: null, unsigned: null, min: null, max: null, len: null,
      max_len: null, min_len: null, one_of: null, default: null, array_of: null,
      scalar: null, format: null, compare: null,
      foreign_key: { ref_table: 't', ref_field: [3], on_delete: 'restrict', on_update: 'no_action' },
      unique: null, auto_now: false, auto_now_add: false } },
  // constraints-dto-unique (3 bytes): 81 0f c3. Recount: 1 + 2 = 3.
  { name: 'constraints-dto-unique', type: 'ConstraintsDto', expected: {
      required: null, nullable: null, unsigned: null, min: null, max: null, len: null,
      max_len: null, min_len: null, one_of: null, default: null, array_of: null,
      scalar: null, format: null, compare: null, foreign_key: null, unique: true,
      auto_now: false, auto_now_add: false } },
  // constraints-dto-auto-now (3 bytes): 81 10 c3. Recount: 1 + 2 = 3.
  { name: 'constraints-dto-auto-now', type: 'ConstraintsDto', expected: {
      required: null, nullable: null, unsigned: null, min: null, max: null, len: null,
      max_len: null, min_len: null, one_of: null, default: null, array_of: null,
      scalar: null, format: null, compare: null, foreign_key: null, unique: null,
      auto_now: true, auto_now_add: false } },
  // constraints-dto-auto-now-add (3 bytes): 81 11 c3. Recount: 1 + 2 = 3.
  { name: 'constraints-dto-auto-now-add', type: 'ConstraintsDto', expected: {
      required: null, nullable: null, unsigned: null, min: null, max: null, len: null,
      max_len: null, min_len: null, one_of: null, default: null, array_of: null,
      scalar: null, format: null, compare: null, foreign_key: null, unique: null,
      auto_now: false, auto_now_add: true } },
  // constraints-dto-full (71 bytes): map16 de 00 12 + 17 pairs (oracle
  // recount lines 123-127). Second recount: 142 hex digits, even.
  { name: 'constraints-dto-full', type: 'ConstraintsDto', expected: {
      required: true, nullable: false, unsigned: true, min: { variant: 'Int', '0': 5 },
      max: { variant: 'Int', '0': 9 }, len: 3, max_len: 7, min_len: 1,
      one_of: [1, 'x'], default: { variant: 'Int', value: 42 }, array_of: 'int',
      scalar: 's', format: 'uuid', compare: { other: [1], op: '>' },
      foreign_key: { ref_table: 't', ref_field: [3], on_delete: 'restrict', on_update: 'no_action' },
      unique: true, auto_now: true, auto_now_add: true } },
  // Round numeric-fkts20 retypes: the table's CreateIndexOp rows are now the
  // TWO shared CreateIndexOp accept vectors (family == type, so the
  // standalone partition requires exactly these names):
  // - `create-index-op-fields-includes-numeric` (26 bytes): fixmap7 87 + the
  //   seven written members {00 "ix", 01 "t", 02 [[1]] numeric, 03 false,
  //   04 false, 05 "main", 0e [[2]] numeric}; the false `if_not_exists` is
  //   skipped (`is_false`) and absent. Recount: 1 + (1+3) + (1+2) + (1+3) +
  //   (1+1) + (1+1) + (1+5) + (1+3) = 26. Second recount: 52 hex digits, even.
  { name: 'create-index-op-fields-includes-numeric', type: 'CreateIndexOp', expected: {
      create_index: 'ix', table: 't', fields: [[1]], unique: false, sorted: false,
      repo: 'main', index_type: null, fts_tokenizer: null, fts_language: null,
      functional_op: null, functional_args: null, vector_dim: null, vector_metric: null,
      vector_quantization: null, include: [[2]], if_not_exists: false } },
  // - `create-index-op-functional-args-map-f17-int1` (29 bytes): fixmap7 87 +
  //   the six minimal members + {0a [ {K(F) bin 0x11: 1} ]} — the literal-dval
  //   slot rides the `DVal` reader, so the map key is the FIELD ID 17n (the
  //   smallest 1-byte LE bin `c4 01 11`), never a string. Recount:
  //   1 + (1+3) + (1+2) + (1+3) + (1+1) + (1+1) + (1+5) + (1+6) = 29.
  //   Second recount: 58 hex digits, even.
  { name: 'create-index-op-functional-args-map-f17-int1', type: 'CreateIndexOp', expected: {
      create_index: 'ix', table: 't', fields: [[1]], unique: false, sorted: false,
      repo: 'main', index_type: null, fts_tokenizer: null, fts_language: null,
      functional_op: null, functional_args: [{ entries: [{ key: 17n, value: 1 }] }],
      vector_dim: null, vector_metric: null, vector_quantization: null,
      include: [], if_not_exists: false } },
  // Round numeric-fkts20 retypes the seven round-C4j2 rows to the NUMERIC
  // golden bytes (fields `[[1]]` / include `[[2]]` u64 IdPath members —
  // `create_index_op_tests.rs` MINIMAL_NUMERIC 30-45 / FULL_NUMERIC 62-83 /
  // the FTS oracle frames 186-230, whose BYTES are numeric `02 91 91 01`).
  // create-index-op-minimal (23 bytes): fixmap6 86 + the six written members
  // (unique/sorted/repo always written). Recount: 1 + (1+3) + (1+2) + (1+3)
  // + (1+1) + (1+1) + (1+5) = 23. Second recount: 46 hex digits, even.
  { name: 'create-index-op-minimal', type: 'CreateIndexOp', expected: {
      create_index: 'ix', table: 't', fields: [[1]], unique: false, sorted: false,
      repo: 'main', index_type: null, fts_tokenizer: null, fts_language: null,
      functional_op: null, functional_args: null, vector_dim: null, vector_metric: null,
      vector_quantization: null, include: [], if_not_exists: false } },
  // create-index-op-full (74 bytes): map16 de 00 10 + all 16 members (oracle
  // recount lines 139-143). Second recount: 148 hex digits, even.
  { name: 'create-index-op-full', type: 'CreateIndexOp', expected: {
      create_index: 'ix', table: 't', fields: [[1]], unique: true, sorted: true,
      repo: 'main', index_type: 'fts', fts_tokenizer: 'whitespace', fts_language: 'en',
      functional_op: 'lower', functional_args: [3], vector_dim: 8, vector_metric: 'l2',
      vector_quantization: 'sq8', include: [[2]], if_not_exists: true } },
  // create-index-op-fts-whitespace (35 bytes): fixmap7 87 + minimal members
  // + [07 aa "whitespace"]. Recount: 23 + 12 = 35. Second recount: 70 digits.
  { name: 'create-index-op-fts-whitespace', type: 'CreateIndexOp', expected: {
      create_index: 'ix', table: 't', fields: [[1]], unique: false, sorted: false,
      repo: 'main', index_type: null, fts_tokenizer: 'whitespace', fts_language: null,
      functional_op: null, functional_args: null, vector_dim: null, vector_metric: null,
      vector_quantization: null, include: [], if_not_exists: false } },
  // create-index-op-fts-unicode (32 bytes): + [07 a7 "unicode"]. Recount:
  // 23 + 9 = 32. Second recount: 64 hex digits, even.
  { name: 'create-index-op-fts-unicode', type: 'CreateIndexOp', expected: {
      create_index: 'ix', table: 't', fields: [[1]], unique: false, sorted: false,
      repo: 'main', index_type: null, fts_tokenizer: 'unicode', fts_language: null,
      functional_op: null, functional_args: null, vector_dim: null, vector_metric: null,
      vector_quantization: null, include: [], if_not_exists: false } },
  // create-index-op-fts-ngram (30 bytes): + [07 a5 "ngram"]. Recount:
  // 23 + 7 = 30. Second recount: 60 hex digits, even.
  { name: 'create-index-op-fts-ngram', type: 'CreateIndexOp', expected: {
      create_index: 'ix', table: 't', fields: [[1]], unique: false, sorted: false,
      repo: 'main', index_type: null, fts_tokenizer: 'ngram', fts_language: null,
      functional_op: null, functional_args: null, vector_dim: null, vector_metric: null,
      vector_quantization: null, include: [], if_not_exists: false } },
  // create-index-op-fts-ngram3 (31 bytes): + [07 a6 "ngram3"]. Recount:
  // 23 + 8 = 31. Second recount: 62 hex digits, even.
  { name: 'create-index-op-fts-ngram3', type: 'CreateIndexOp', expected: {
      create_index: 'ix', table: 't', fields: [[1]], unique: false, sorted: false,
      repo: 'main', index_type: null, fts_tokenizer: 'ngram3', fts_language: null,
      functional_op: null, functional_args: null, vector_dim: null, vector_metric: null,
      vector_quantization: null, include: [], if_not_exists: false } },
  // create-index-op-fts-stemmed-en (35 bytes): + [07 aa "stemmed_en"].
  // Recount: 23 + 12 = 35. Second recount: 70 hex digits, even.
  { name: 'create-index-op-fts-stemmed-en', type: 'CreateIndexOp', expected: {
      create_index: 'ix', table: 't', fields: [[1]], unique: false, sorted: false,
      repo: 'main', index_type: null, fts_tokenizer: 'stemmed_en', fts_language: null,
      functional_op: null, functional_args: null, vector_dim: null, vector_metric: null,
      vector_quantization: null, include: [], if_not_exists: false } },
];
