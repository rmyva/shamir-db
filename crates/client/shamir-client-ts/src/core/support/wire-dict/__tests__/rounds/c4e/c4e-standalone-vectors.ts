/**
 * Round C4e standalone accept goldens (DATA-ONLY): the EXPORTABLE table of
 * the eight NEW accept vectors of the Filter component (the 13th FilterValue
 * id plus the representative Filter variant shapes the six oracle goldens
 * did not cover). The table is spread into `NESTED_ACCEPT_VECTORS` in
 * `root/__tests__/root-nested-standalone.test.ts` (which owns the 124-row
 * count and the fixture exhaustiveness check); the roundtrip test logic and
 * the table shape pin live in `c4e-filter-controls.test.ts`. This module
 * imports no vitest and registers no tests, so importing it from another
 * test file cannot leak a `describe`/`it` into the importing test context.
 */

import type { NestedAcceptRow } from '../../../ids/__tests__/standalone-c4-vectors.js';

/**
 * The eight new C4e accept vectors, in shared-fixture (snapshot-key) order.
 * Every `expected` is the named form `readSliceValue` produces and the ONLY
 * form `writeSliceValue` re-encodes canonically; the byte recounts sit next
 * to the rows in the shared JSON fixture block.
 */
export const C4E_ACCEPT_GOLDENS: readonly NestedAcceptRow[] = [
  // filter-value-null (1 byte): the bare unit id 00 (Null). Recount #1:
  // 1 byte. Recount #2: 2 hex digits, even.
  { name: 'filter-value-null', type: 'FilterValue', expected: { variant: 'Null' } },
  // filter-is-null (6 bytes): `81 09 81 00 91 01`. Recount #2: 12 hex.
  { name: 'filter-is-null', type: 'Filter', expected: { variant: 'is_null', field: [1n] } },
  // filter-like (10 bytes): `81 06 82 00 91 01 01 a1 70`. Recount #2: 20 hex.
  { name: 'filter-like', type: 'Filter', expected: { variant: 'like', field: [1n], pattern: 'p' } },
  // filter-in (12 bytes): `81 0b 82 00 91 01 01 91 81 02 01`. Recount #2: 24 hex.
  { name: 'filter-in', type: 'Filter', expected: {
      variant: 'in', field: [1n], values: [{ variant: 'Int', value: 1 }] } },
  // filter-not (10 bytes): `81 15 81 00 81 09 81 00 91 01`. Recount #2: 20 hex.
  { name: 'filter-not', type: 'Filter', expected: {
      variant: 'not', filter: { variant: 'is_null', field: [1n] } } },
  // filter-or (11 bytes): `81 14 81 00 91 81 09 81 00 91 01`. Recount #2: 22 hex.
  { name: 'filter-or', type: 'Filter', expected: {
      variant: 'or', filters: [{ variant: 'is_null', field: [1n] }] } },
  // filter-value-compare (13 bytes): `81 17 83 00 81 02 01 01 00 02 81 02 02`
  // (cmp ValueCompareOp::Eq = the bare id 00). Recount #2: 26 hex.
  { name: 'filter-value-compare', type: 'Filter', expected: {
      variant: 'value_compare',
      left: { variant: 'Int', value: 1 },
      cmp: 'eq',
      right: { variant: 'Int', value: 2 } } },
  // filter-vector-similarity (15 bytes): `81 19 83 00 91 01 01 91 ca 3f 80
  // 00 00 02 02` — the float32 1.0 is `ca 3f 80 00 00`; ef_search and
  // oversample are None and OMITTED. Recount #1: 2 + 1 + 3 + 1 + 6 + 1 + 1
  // = 15. Recount #2: 30 hex digits, even.
  { name: 'filter-vector-similarity', type: 'Filter', expected: {
      variant: 'vector_similarity', field: [1n], query: [1], k: 2, ef_search: null, oversample: null } },
];
