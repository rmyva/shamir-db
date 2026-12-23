/**
 * The standalone nested accept vectors added by round C4d (task #257): the
 * eight shared `ReplRequest` goldens (family `admin`,
 * `converted/admin_side/repl_request_tests.rs` lines 50-216), the three
 * admin request goldens (`list_shape_stats_req_tests.rs` lines 13-14 and
 * `reset_shape_stats_req_tests.rs` line 12), the three hand-derived
 * `ListActivityReq` goldens (`list_activity_req_tests.rs` NUMERIC lines
 * 15-18 and the declaration-index grid lines 106-110) and the hand-derived
 * `SchemaMigrationPredecessor` golden (`schema_migration_admin_op_tests.rs`
 * `PLAN_NUMERIC` lines 191-199). Split out of
 * `root/__tests__/root-nested-standalone.test.ts` (that folder is full); the
 * table is spread into `NESTED_ACCEPT_VECTORS` there, which owns the count
 * and exhaustiveness checks against the shared JSON fixture, and the round
 * controls live in `../__tests__/c4d-controls.test.ts`.
 */

export interface NestedAcceptRow {
  readonly name: string;
  readonly type: string;
  readonly expected: unknown;
}

export const C4D_NESTED_ACCEPT_VECTORS: ReadonlyArray<NestedAcceptRow> = [
  // ── Round C4d: the shared `ReplRequest` goldens (family `admin`). Every
  // `expected` is the named form `readSliceValue` produces (the
  // `{ variant, ...members }` discriminated object) and the ONLY form
  // `writeSliceValue` re-encodes canonically; absent `None` members decode
  // as `null` and re-encode OMITTED (`skip_serializing_if`).
  // Recount repl-request-hello (8 bytes): 81 00 = {variant id 0 (hello)},
  // 82 = payload map(2), 00 01 = proto_ver 1, 01 a1 6e = node_id "n".
  // 2 + 1 + 2 + 3 = 8. Second recount: 16 hex digits, even.
  { name: 'repl-request-hello', type: 'ReplRequest', expected: {
      variant: 'hello',
      proto_ver: 1,
      node_id: 'n',
      capabilities: null,
    } },
  // Recount repl-request-hello-capabilities (12 bytes): as hello plus the
  // third entry 02 91 a1 78 (capabilities ["x"]); 2 + 1 + 2 + 3 + 4 = 12.
  // Second recount: 24 hex digits, even.
  { name: 'repl-request-hello-capabilities', type: 'ReplRequest', expected: {
      variant: 'hello',
      proto_ver: 1,
      node_id: 'n',
      capabilities: ['x'],
    } },
  // Recount repl-request-hello-proto-ver-max (12 bytes): 00 ce ff ff ff ff
  // = proto_ver u32::MAX (key + uint32 marker + 4 payload bytes);
  // 2 + 1 + 6 + 3 = 12. Second recount: 24 hex digits, even.
  { name: 'repl-request-hello-proto-ver-max', type: 'ReplRequest', expected: {
      variant: 'hello',
      proto_ver: 4294967295,
      node_id: 'n',
      capabilities: null,
    } },
  // Recount repl-request-pull-minimal (13 bytes): 81 01 = {variant id 1
  // (pull)}, 84 = payload map(4): 00 a1 64 ("d"), 01 a1 72 ("r"), 02 02
  // (from_version 2), 03 03 (limit 3); ids 4 and 5 stay absent.
  // 2 + 1 + 3 + 3 + 2 + 2 = 13. Second recount: 26 hex digits, even.
  { name: 'repl-request-pull-minimal', type: 'ReplRequest', expected: {
      variant: 'pull',
      db: 'd',
      repo: 'r',
      from_version: 2,
      limit: 3,
      wait_ms: null,
      capabilities: null,
    } },
  // Recount repl-request-pull-wait-ms (15 bytes): as pull-minimal plus
  // 04 04 (wait_ms 4); 13 + 2 = 15. Second recount: 30 hex digits, even.
  { name: 'repl-request-pull-wait-ms', type: 'ReplRequest', expected: {
      variant: 'pull',
      db: 'd',
      repo: 'r',
      from_version: 2,
      limit: 3,
      wait_ms: 4,
      capabilities: null,
    } },
  // Recount repl-request-pull-capabilities (17 bytes): as pull-minimal plus
  // 05 91 a1 78 (capabilities ["x"]); 13 + 4 = 17. Second recount: 34 hex
  // digits, even.
  { name: 'repl-request-pull-capabilities', type: 'ReplRequest', expected: {
      variant: 'pull',
      db: 'd',
      repo: 'r',
      from_version: 2,
      limit: 3,
      wait_ms: null,
      capabilities: ['x'],
    } },
  // Recount repl-request-pull-both-optionals (19 bytes): as pull-minimal
  // plus 04 04 and 05 91 a1 78; 13 + 2 + 4 = 19. Second recount: 38 hex
  // digits, even.
  { name: 'repl-request-pull-both-optionals', type: 'ReplRequest', expected: {
      variant: 'pull',
      db: 'd',
      repo: 'r',
      from_version: 2,
      limit: 3,
      wait_ms: 4,
      capabilities: ['x'],
    } },
  // Recount repl-request-pull-integer-boundaries (31 bytes): 81 01 85
  // (3) + 00 a1 64 (3) + 01 a1 72 (3) + 02 cf + 8xff (10, u64::MAX) +
  // 03 ce + 4xff (6) + 04 ce + 4xff (6) = 31. Second recount: 62 hex
  // digits, even.
  { name: 'repl-request-pull-integer-boundaries', type: 'ReplRequest', expected: {
      variant: 'pull',
      db: 'd',
      repo: 'r',
      from_version: 18446744073709551615n,
      limit: 4294967295,
      wait_ms: 4294967295,
      capabilities: null,
    } },
  // ── The admin request goldens (family `admin`, adapter-owned types).
  // Recount list-shape-stats-req-with-limit (9 bytes): 82 = map(2),
  // 00 a4 6d 61 69 6e = repo "main" (6), 01 40 = limit 64 (2).
  // 1 + 6 + 2 = 9. Second recount: 18 hex digits, even.
  { name: 'list-shape-stats-req-with-limit', type: 'ListShapeStatsReq', expected: {
      repo: 'main',
      limit: 64,
    } },
  // Recount list-shape-stats-req-without-limit (7 bytes): 81 = map(1),
  // 00 a4 6d 61 69 6e = repo "main" (6); id 1 stays absent (one entry, no
  // server default on the wire). 1 + 6 = 7. Second recount: 14 hex digits.
  { name: 'list-shape-stats-req-without-limit', type: 'ListShapeStatsReq', expected: {
      repo: 'main',
      limit: null,
    } },
  // Recount reset-shape-stats-req (7 bytes): 81 = map(1), 00 a4 6d 61 69 6e
  // = repo "main" (6). 1 + 6 = 7. Second recount: 14 hex digits, even.
  { name: 'reset-shape-stats-req', type: 'ResetShapeStatsReq', expected: {
      repo: 'main',
    } },
  // ── The hand-derived `ListActivityReq` goldens (oracle NUMERIC constants,
  // `list_activity_req_tests.rs` lines 15-18; declaration-index grid lines
  // 106-110). Recount list-activity-with-options (10 bytes): 84 = map(4),
  // 00 01 = scope Own, 01 01 = kind Requests, 02 0a = limit 10,
  // 03 a1 63 = continuation "c". 1 + 2 + 2 + 2 + 3 = 10. Second recount:
  // 20 hex digits, even.
  { name: 'list-activity-with-options', type: 'ListActivityReq', expected: {
      scope: 'own',
      kind: 'requests',
      limit: 10,
      continuation: 'c',
    } },
  // Recount list-activity-without-options (5 bytes): 82 = map(2), 00 01,
  // 01 01 (oracle NUMERIC_WITHOUT_OPTIONS line 16). 1 + 2 + 2 = 5.
  // Second recount: 10 hex digits, even.
  { name: 'list-activity-without-options', type: 'ListActivityReq', expected: {
      scope: 'own',
      kind: 'requests',
      limit: null,
      continuation: null,
    } },
  // Recount list-activity-scope-all-kind-all (5 bytes): 82 = map(2),
  // 00 00 = scope All (index 0), 01 04 = kind All (index 4; grid line 106).
  // 1 + 2 + 2 = 5. Second recount: 10 hex digits, even.
  { name: 'list-activity-scope-all-kind-all', type: 'ListActivityReq', expected: {
      scope: 'all',
      kind: 'all',
      limit: null,
      continuation: null,
    } },
  // ── The hand-derived `SchemaMigrationPredecessor` golden
  // (`schema_migration_admin_op_tests.rs` PLAN_NUMERIC lines 191-199: the
  // predecessor map at member id 2 of the plan frame is
  // `82 01 00 02 dc 00 20` + 32 zero bytes). Recount (39 bytes): 82 =
  // map(2) (migration_id id 0 ABSENT — the hole rule), 01 00 = ordinal 0,
  // 02 = member id 2, dc 00 20 = array16(32) + 32 zeros. 1 + 2 + 4 + 32 = 39.
  // Second recount: 78 hex digits, even.
  { name: 'schema-migration-predecessor-zero', type: 'SchemaMigrationPredecessor', expected: {
      migration_id: null,
      ordinal: 0,
      checksum: new Uint8Array(32),
    } },
  { name: 'repl-error-numeric-code', type: 'ReplResponse', expected: {
      variant: 'error',
      leader_epoch: 1,
      fault_code: 10,
    } },
];
