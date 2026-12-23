/**
 * Round C4hi standalone accept vectors (task #2116): the 22 goldens of the
 * six newly slice-owned structs — the 16 NEW oracle-pinned accepts appended
 * to `numeric_vectors.json` plus the SIX pre-existing vectors whose types
 * joined the slice this round and therefore enter the standalone table here.
 * The table is spread into `NESTED_ACCEPT_VECTORS` in
 * `root/__tests__/root-nested-standalone.test.ts` (which owns the exhaust-
 * iveness and total-count checks); the round controls live in
 * `./c4hi-controls.test.ts`. This module imports no vitest and registers no
 * tests, so importing it from another test file cannot leak a
 * `describe`/`it` into the importing test context.
 */

import type { NestedAcceptRow } from '../../../ids/__tests__/standalone-c4-vectors.js';

/** The shared `Filter::Eq` named form whose bytes are the oracle's 12-byte
 * golden `81 00 82 00 91 a1 78 01 81 05 a1 79` (delete_op_tests.rs lines
 * 10-12; the same bytes as the C4e `filter-eq-string` vector). */
const FILTER_EQ = { variant: 'eq', field: [17n], value: { variant: 'String', value: 'y' } };

/**
 * The round C4hi accept vectors, in shared-fixture order. Every `expected`
 * is the named form `readSliceValue` produces and the ONLY form
 * `writeSliceValue` re-encodes canonically; byte recounts sit beside each
 * row and are repeated in the shared JSON block.
 */
export const C4HI_NESTED_ACCEPT_VECTORS: readonly NestedAcceptRow[] = [
  // ── the six pre-existing goldens whose types joined the slice ──
  // delete-op-canonical (29 bytes): DELETE_FULL (delete_op_tests.rs lines
  // 21-24): fixmap(4); 00 a5 "users" (7) — the TableRef string shorthand
  // whose named form is { repo: 'main', table: 'users' } — 01 + the
  // Filter::Eq golden (13),
  // 02 81 00 91 a1 61 (select {fields: ["a"]}, 6), 03 07 (2).
  // Recount #1: 1 + 7 + 13 + 6 + 2 = 29. Recount #2: 58 hex digits, even.
  { name: 'delete-op-canonical', type: 'DeleteOp', expected: {
      delete_from: { repo: 'main', table: 'users' },
      where: FILTER_EQ,
      select: { fields: [[1]] },
      expected_version: 7,
    } },
  // call-op-canonical (16 bytes): CALL_FULL (call_op_tests.rs lines 12-14):
  // fixmap(3); 00 a2 "fn" (4), 01 91 81 02 07 (5), 02 a4 "main" (6).
  // Recount #1: 1 + 4 + 5 + 6 = 16. Recount #2: 32 hex digits, even.
  { name: 'call-op-canonical', type: 'CallOp', expected: {
      call: 'fn',
      params: [{ variant: 'Int', value: 7 }],
      repo: 'main',
    } },
  // group-by-empty (3 bytes): GROUP_EMPTY (group_by_tests.rs line 17):
  // fixmap(1) {0: fixarray(0)}; `having` absent decodes null.
  // Recount #1: 1 + 1 + 1 = 3. Recount #2: 6 hex digits, even.
  { name: 'group-by-empty', type: 'GroupBy', expected: { fields: [], having: null, output_slots: [] } },
  // create-repo-op-minimal (4 bytes): CREATE_MINIMAL (repo_ops_tests.rs
  // line 36): fixmap(1) {0: "r"}; every defaulted member decodes through
  // its pinned `dv`. Recount #1: 1 + 3 = 4. Recount #2: 8 hex digits, even.
  { name: 'create-repo-op-minimal', type: 'CreateRepoOp', expected: {
      create_repo: 'r', engine: null, path: null, tables: [], if_not_exists: false, durability: null,
    } },
  // alter-repo-op-durability-default (6 bytes): ALTER_WITH_DEFAULT_DURABILITY
  // (repo_ops_tests.rs line 70): fixmap(2) {0: "r", 1: fixmap(0)} — the
  // adapter's all-None durability decodes four explicit nulls.
  // Recount #1: 1 + 3 + 2 = 6. Recount #2: 12 hex digits, even.
  { name: 'alter-repo-op-durability-default', type: 'AlterRepoOp', expected: {
      alter_repo: 'r',
      durability: { wal_commit: null, wal_retention_max_bytes: null, on_wal_retention_exceeded: null, replication_serve: null },
    } },
  // subscription-source-minimal (10 bytes): SOURCE_MINIMAL
  // (subscription_tests.rs line 62): fixmap(2) {0: "users", 2: 00} — the
  // `filter` hole is skipped and `events` decodes the pinned `all` default.
  // Recount #1: 1 + 7 + 2 = 10. Recount #2: 20 hex digits, even.
  { name: 'subscription-source-minimal', type: 'SubscriptionSource', expected: {
      table: { repo: 'main', table: 'users' }, filter: null, events: 'all',
    } },
  // ── the fourteen NEW oracle-pinned accepts ──
  // delete-op-both-skipped (21 bytes): both Option members skipped
  // (delete_op_tests.rs lines 120-123): fixmap(2); 00 a5 "users" (7),
  // 01 + the Filter::Eq golden (13). Recount #1: 1 + 7 + 13 = 21.
  // Recount #2: 42 hex digits, even.
  { name: 'delete-op-both-skipped', type: 'DeleteOp', expected: {
      delete_from: { repo: 'main', table: 'users' }, where: FILTER_EQ, select: null, expected_version: null,
    } },
  // delete-op-version-128 (24 bytes): the u64 boundary frame {0: table,
  // 1: filter, 3: cc 80} (delete_op_tests.rs lines 81-95, boundary v=128;
  // the select hole is skipped so the map has THREE entries):
  // 83 00 a5 users(5) 01 FILTER(12) 03 cc 80 = 1 (map header) + 1 (key) +
  // 6 (a5 + 5 payload) + 1 (key) + 12 (Filter) + 1 (key) + 2 (cc 80) = 24.
  // Recount #1: 24. Recount #2: 48 hex digits, even.
  { name: 'delete-op-version-128', type: 'DeleteOp', expected: {
      delete_from: { repo: 'main', table: 'users' }, where: FILTER_EQ, select: null, expected_version: 128,
    } },
  // delete-op-select-empty-map (25 bytes): the fields-None select frame
  // (delete_op_tests.rs lines 181-185): fixmap(4); select = the EMPTY map
  // 0x80 (DeleteSelect with its own skipped member), version 07.
  // Recount #1: 1 + 7 + 13 + 2 + 2 = 25. Recount #2: 50 hex digits, even.
  { name: 'delete-op-select-empty-map', type: 'DeleteOp', expected: {
      delete_from: { repo: 'main', table: 'users' }, where: FILTER_EQ, select: { fields: null }, expected_version: 7,
    } },
  // call-op-params-skipped (11 bytes): the empty-params skip hole
  // (call_op_tests.rs lines 45-47): fixmap(2) {0: "fn", 2: "main"}; params
  // decodes through the pinned `[]` default. Recount #1: 1 + 4 + 6 = 11.
  // Recount #2: 22 hex digits, even.
  { name: 'call-op-params-skipped', type: 'CallOp', expected: {
      call: 'fn', params: [], repo: 'main',
    } },
  // call-op-repo-explicit (14 bytes): the skipped-params frame with an
  // explicit non-default repo (canonical re-encode of {call: "fn",
  // params: [], repo: "archive"}): fixmap(2); 00 a2 "fn" (4),
  // 02 a7 "archive" (9). Byte-distinct from the pre-existing CALL_FULL
  // `call-op-canonical` golden. Recount #1: 1 + 4 + 9 = 14.
  // Recount #2: 28 hex digits, even.
  { name: 'call-op-repo-explicit', type: 'CallOp', expected: {
      call: 'fn', params: [], repo: 'archive',
    } },
  // group-by-field-id-1 (7 bytes): the numeric field-path form
  // fixmap(2) {0: fixarray(1){fixarray(1){01}}, 2: fixarray(1){00}}.
  { name: 'group-by-field-id-1', type: 'GroupBy', expected: {
      fields: [[1]], having: null, output_slots: [0],
    } },
  { name: 'group-by-field-id-1-having-eq', type: 'GroupBy', expected: {
      fields: [[1]],
      having: { variant: 'eq', field: [1n], value: { variant: 'String', value: 'y' } },
      output_slots: [0],
    } },
  { name: 'group-by-having-output-slot', type: 'GroupBy', expected: {
      fields: [[1]],
      having: { variant: 'eq', field: { 0: 0n }, value: { variant: 'Bool', value: true } },
      output_slots: [0],
    } },
  // create-repo-op-tables (8 bytes): CREATE_TABLES (repo_ops_tests.rs
  // line 38): fixmap(2) {0: "r", 3: ["t"]}. Recount #1: 1 + 3 + 4 = 8.
  // Recount #2: 16 hex digits, even.
  { name: 'create-repo-op-tables', type: 'CreateRepoOp', expected: {
      create_repo: 'r', engine: null, path: null, tables: ['t'], if_not_exists: false, durability: null,
    } },
  // create-repo-op-full (20 bytes): CREATE_FULL (repo_ops_tests.rs lines
  // 44-52): fixmap(6); 00 a1 "r" (3), 01 a3 "mem" (5), 02 a1 "p" (3),
  // 03 91 a1 "t" (4), 04 c3 (2), 05 80 (2 — the adapter's all-None map).
  // Recount #1: 1 + 3 + 5 + 3 + 4 + 2 + 2 = 20. Recount #2: 40 hex digits, even.
  { name: 'create-repo-op-full', type: 'CreateRepoOp', expected: {
      create_repo: 'r', engine: 'mem', path: 'p', tables: ['t'], if_not_exists: true,
      durability: { wal_commit: null, wal_retention_max_bytes: null, on_wal_retention_exceeded: null, replication_serve: null },
    } },
  // create-repo-op-durability-full (18 bytes): CREATE_DURABILITY_FULL
  // (repo_ops_tests.rs lines 59-67): fixmap(2); 00 a1 "r" (3); 05 84 00 01
  // 01 a4 "1024" 02 01 03 01 (14). Recount #1: 1 + 3 + 14 = 18.
  // Recount #2: 36 hex digits, even.
  { name: 'create-repo-op-durability-full', type: 'CreateRepoOp', expected: {
      create_repo: 'r', engine: null, path: null, tables: [], if_not_exists: false,
      durability: {
        wal_commit: 'synced',
        wal_retention_max_bytes: 1024n,
        on_wal_retention_exceeded: 'declare_gap',
        replication_serve: 'completed_reseed',
      },
    } },
  // alter-repo-op-minimal (4 bytes): the durability-absent decode hole
  // (repo_ops_tests.rs lines 181-184): fixmap(1) {0: "r"}.
  // Recount #1: 1 + 3 = 4. Recount #2: 8 hex digits, even.
  { name: 'alter-repo-op-minimal', type: 'AlterRepoOp', expected: {
      alter_repo: 'r', durability: null,
    } },
  // alter-repo-op-u64max (28 bytes): ALTER_DURABILITY_U64_MAX
  // (repo_ops_tests.rs lines 75-81): fixmap(2); 00 a1 "r" (3); 01 81 01 b4
  // + 20 ASCII digits (24). Recount #1: 1 + 3 + 24 = 28.
  // Recount #2: 56 hex digits, even.
  { name: 'alter-repo-op-u64max', type: 'AlterRepoOp', expected: {
      alter_repo: 'r',
      durability: { wal_commit: null, wal_retention_max_bytes: 18446744073709551615n, on_wal_retention_exceeded: null, replication_serve: null },
    } },
  // subscription-source-events-put (10 bytes): SOURCE_EVENTS_PUT
  // (subscription_tests.rs line 65): fixmap(2) {0: "users", 2: 01}.
  // Recount #1: 1 + 7 + 2 = 10. Recount #2: 20 hex digits, even.
  { name: 'subscription-source-events-put', type: 'SubscriptionSource', expected: {
      table: { repo: 'main', table: 'users' }, filter: null, events: 'put',
    } },
  // subscription-source-with-filter (23 bytes): SOURCE_WITH_FILTER
  // (subscription_tests.rs lines 70-75): fixmap(3); 00 a5 "users" (7),
  // 01 + the Filter::Eq golden (13), 02 00 (2). Recount #1: 1 + 7 + 13 + 2
  // = 23. Recount #2: 46 hex digits, even.
  { name: 'subscription-source-with-filter', type: 'SubscriptionSource', expected: {
      table: { repo: 'main', table: 'users' }, filter: FILTER_EQ, events: 'all',
    } },
  // delete-op-select-present-version-skipped (27 bytes): the select-present /
  // version-absent frame {0: table, 1: filter, 2: select}
  // (delete_op_tests.rs lines 139-148): fixmap(3); 00 a5 "users" (7),
  // 01 + the Filter::Eq golden (13), 02 81 00 91 a1 61 (6).
  // Recount #1: 1 + 7 + 13 + 6 = 27. Recount #2: 54 hex digits, even.
  { name: 'delete-op-select-present-version-skipped', type: 'DeleteOp', expected: {
      delete_from: { repo: 'main', table: 'users' }, where: FILTER_EQ, select: { fields: [[1]] }, expected_version: null,
    } },
  // create-repo-op-if-not-exists (6 bytes): CREATE_IF_NOT_EXISTS
  // (repo_ops_tests.rs lines 39-40, pinned by the decode test at lines
  // 94-110): fixmap(2) {0: "r", 4: c3} — the only non-defaulted member among
  // the defaulted ones. Recount #1: 1 + 3 + 2 = 6. Recount #2: 12 hex
  // digits, even.
  { name: 'create-repo-op-if-not-exists', type: 'CreateRepoOp', expected: {
      create_repo: 'r', engine: null, path: null, tables: [], if_not_exists: true, durability: null,
    } },
];
