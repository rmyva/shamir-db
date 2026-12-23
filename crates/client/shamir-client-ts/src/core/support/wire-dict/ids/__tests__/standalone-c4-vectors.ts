/**
 * The standalone nested accept vectors added by round C4gh (12 plain-type
 * goldens) and round C4c-2 (11 adapter-owned goldens), split out of
 * `root/__tests__/root-nested-standalone.test.ts` to keep that file within the
 * 1000-line limit (that folder is at its 7-entry limit). The table is spread
 * into `NESTED_ACCEPT_VECTORS` there, which owns the count and exhaustiveness
 * checks against the shared JSON fixture.
 */

export interface NestedAcceptRow {
  readonly name: string;
  readonly type: string;
  readonly expected: unknown;
}

export const C4_NESTED_ACCEPT_VECTORS: ReadonlyArray<NestedAcceptRow> = [
  // Round C4gh item 4: the oracle-pinned plain types that need no adapter —
  // read-chain leaves, access/purge ops, subscription action, DDL enums.
  // Every `expected` is the named form `readSliceValue` produces and the
  // ONLY form `writeSliceValue` re-encodes canonically.
  // Recount (15 bytes): 81 00 = {variant id 0 (create_hash_index)}, 82 =
  // payload map(2) {0: a2 69 78 "ix", 1: a6 6f 72 64 65 72 73 "orders"}.
  // 2 + 1 + 3 + 9 = 15. Second recount: 30 hex digits, even.
  { name: 'ddl-op-kind-create-hash-index', type: 'DdlOpKind', expected: {
      variant: 'create_hash_index',
      index_name: 'ix',
      table_name: 'orders',
    } },
  // Recount (1 byte): the bare unit id 00 (in_progress).
  { name: 'ddl-op-state-in-progress-canonical', type: 'DdlOpState', expected: 'in_progress' },
  // Recount (11 bytes): 81 00 = {variant id 0 (version)}, cf = UINT64
  // marker, ff ff ff ff ff ff ff ff = u64::MAX (8 payload bytes).
  // 2 + 1 + 8 = 11. Second recount: 22 hex digits, even.
  { name: 'at-version-u64-max', type: 'At', expected: {
      variant: 'version',
      '0': 18446744073709551615n,
    } },
  // Recount (7 bytes): 82 = fixmap(2) {0: 91 a1 78 (["x"]), 1: 00 (asc)};
  // the Option member `nulls` is absent and decodes null.
  // 1 + 1 + 3 + 1 + 1 = 7 (the oracle ITEM_DEFAULT is 7 bytes). Second
  // recount: 14 hex digits, even.
  { name: 'order-by-item-asc-field-x', type: 'OrderByItem', expected: {
      field: ['x'],
      direction: 'asc',
      nulls: null,
    } },
  // Recount (3 bytes): 81 00 = {member 0 (items)}, 90 = fixarray(0).
  // 2 + 1 = 3. Second recount: 6 hex digits, even.
  { name: 'order-by-empty', type: 'OrderBy', expected: { items: [] } },
  // Recount (4 bytes): 81 02 = {variant id 2 (set_profile)}, a1 70 = "p".
  // 2 + 2 = 4. Second recount: 8 hex digits, even.
  { name: 'sub-action-set-profile', type: 'SubAction', expected: {
      variant: 'set_profile',
      '0': 'p',
    } },
  // Recount (6 bytes): 82 = fixmap(2) {0: a1 73 "s", 1: 00 (pause)}.
  // 1 + 3 + 2 = 6. Second recount: 12 hex digits, even.
  { name: 'alter-subscription-op-pause', type: 'AlterSubscriptionOp', expected: {
      alter_subscription: 's',
      action: 'pause',
    } },
  // Recount (27 bytes): 83 = fixmap(3); 00 + the 19-byte ResourceRef Table
  // payload (81 02 81 00 93 "db" "main" "users"), 01 03 (group = Some(3)),
  // 02 a2 61 62 (hmac "ab"). 1 + 1 + 19 + 2 + 4 = 27. Second recount:
  // 54 hex digits, even.
  { name: 'chgrp-canonical', type: 'ChgrpOp', expected: {
      chgrp: { variant: 'Table', table: ['db', 'main', 'users'] },
      group: 3,
      hmac: 'ab',
    } },
  // Recount (27 bytes): as chgrp-canonical but member 1 = 07 (owner 7).
  // Second recount: 54 hex digits, even.
  { name: 'chown-canonical', type: 'ChownOp', expected: {
      chown: { variant: 'Table', table: ['db', 'main', 'users'] },
      owner: 7,
      hmac: 'ab',
    } },
  // Recount (29 bytes): as chown-canonical but member 1 = cd 01 c0
  // (uint16 marker + 448, 3 bytes). 1 + 1 + 19 + 4 + 4 = 29. Second
  // recount: 58 hex digits, even.
  { name: 'chmod-canonical', type: 'ChmodOp', expected: {
      chmod: { variant: 'Table', table: ['db', 'main', 'users'] },
      mode: 448,
      hmac: 'ab',
    } },
  // Recount (5 bytes): 81 01 = {variant id 1 (older_than_age)}, 81 00 =
  // payload map(1) {member 0}, 3c = 60. 2 + 2 + 1 = 5. Second recount:
  // 10 hex digits, even.
  { name: 'purge-scope-age', type: 'PurgeScope', expected: {
      variant: 'older_than_age',
      age_secs: 60,
    } },
  // Recount (24 bytes): 84 = fixmap(4); 00 a5 "users" (7), 01 a4 "main" (6),
  // 02 + the 5-byte PurgeScope payload, 03 a2 "ab" (4).
  // 1 + 7 + 6 + 6 + 4 = 24. Second recount: 48 hex digits, even.
  { name: 'purge-history-canonical', type: 'PurgeHistoryOp', expected: {
      purge_history: 'users',
      repo: 'main',
      scope: { variant: 'older_than_age', age_secs: 60 },
      hmac: 'ab',
    } },
  // Round C4c-2: the eleven adapter-owned standalone goldens. Each hex is
  // the oracle literal, recounted twice next to the expectation.
  // table-ref-main (6 bytes): a5 = fixstr(5), 75 73 65 72 73 = "users".
  // Recount #1: 1 + 5 = 6. Recount #2: 12 hex digits, even.
  { name: 'table-ref-main', type: 'TableRef', expected: { repo: 'main', table: 'users' } },
  // table-ref-pair (14 bytes): 92 = fixarray(2), a3 68 6f 74 = "hot" (4),
  // a8 73 65 73 73 69 6f 6e 73 = "sessions" (9). Recount #1: 1 + 4 + 9 = 14.
  // Recount #2: 28 hex digits, even.
  { name: 'table-ref-pair', type: 'TableRef', expected: { repo: 'hot', table: 'sessions' } },
  // record-id-bin16 (18 bytes): c4 = bin8, 10 = 16, then 0x07 sixteen times.
  // Recount #1: 2 + 16 = 18. Recount #2: 36 hex digits, even.
  { name: 'record-id-bin16', type: 'RecordId', expected: new Uint8Array(16).fill(0x07) },
  // durability-override-empty (1 byte): 80 = fixmap(0), every Option member
  // skipped (each absent Rust `None` decodes as `null`); 1 byte, 2 hex digits.
  { name: 'durability-override-empty', type: 'DurabilityOverride', expected: {
      wal_commit: null,
      wal_retention_max_bytes: null,
      on_wal_retention_exceeded: null,
      replication_serve: null,
    } },
  // durability-override-full (13 bytes): 84 = fixmap(4), 00 01 (wal_commit
  // Synced), 01 a4 31 30 32 34 (retention "1024", 6), 02 01 (DeclareGap),
  // 03 01 (CompletedReseed); 1 + 2 + 6 + 2 + 2 = 13 bytes, 26 hex digits.
  { name: 'durability-override-full', type: 'DurabilityOverride', expected: {
      wal_commit: 'synced',
      wal_retention_max_bytes: 1024n,
      on_wal_retention_exceeded: 'declare_gap',
      replication_serve: 'completed_reseed',
    } },
  // durability-override-retention-u64max (23 bytes): 81 = fixmap(1), 01 = id 1,
  // b4 = fixstr(20), the 20 digits of u64::MAX; 1 + 2 + 20 = 23, 46 hex digits.
  { name: 'durability-override-retention-u64max', type: 'DurabilityOverride', expected: {
      wal_commit: null,
      wal_retention_max_bytes: 18446744073709551615n,
      on_wal_retention_exceeded: null,
      replication_serve: null,
    } },
  // transaction-info-minimal: 83 00 01 01 a7 61 62 6f 72 74 65 64 07 c3 —
  // fixmap(3): tx_id pair (00 01), status pair (01 + a7 + 7 chars = 9 bytes
  // TOTAL), materialized pair (07 c3); 1 + 2 + 9 + 2 = 14 bytes, 28 hex.
  { name: 'transaction-info-minimal', type: 'TransactionInfo', expected: {
      tx_id: 1n,
      status: 'aborted',
      reason: null,
      abort_code: null,
      error: null,
      snapshot_version: null,
      commit_version: null,
      materialized: true,
      visibility: null,
    } },
  // transaction-info-populated (21 bytes): 88 = fixmap(8), 00 07 (tx_id 7),
  // 01 01 (status aborted = bare id 1), 02 81 00 0a (reason = the flat
  // WireFault map {0: 10}), 03 06 (abort_code 6), 04 81 00 06 (error =
  // WireFault {0: 6}), 05 05, 06 06, 07 c2. Recount #1 (byte enumeration):
  // 88 00 07 01 01 02 81 00 0a 03 06 04 81 00 06 05 05 06 06 07 c2 = 21
  // bytes; recount #2 (groups): 1 + 2 + 2 + 4 + 2 + 4 + 2 + 2 + 2 = 21
  // bytes, 42 hex digits, even.
  { name: 'transaction-info-populated', type: 'TransactionInfo', expected: {
      tx_id: 7n,
      status: 'aborted',
      reason: { code: 10 },
      abort_code: 6n,
      error: { code: 6 },
      snapshot_version: 5n,
      commit_version: 6n,
      materialized: false,
      visibility: null,
    } },
  // transaction-info-indeterminate (15 bytes): 86 = fixmap(6), 00 08 (tx_id),
  // 01 02 (status indeterminate = bare id 2), 04 81 00 0a (error = WireFault
  // {0: 10}), 05 09, 06 0a, 07 c2. Recount #2: 86 00 08 01 02 04 81 00 0a
  // 05 09 06 0a 07 c2 = 15 bytes, 30 hex digits, even.
  { name: 'transaction-info-indeterminate', type: 'TransactionInfo', expected: {
      tx_id: 8n,
      status: 'indeterminate',
      reason: null,
      abort_code: null,
      error: { code: 10 },
      snapshot_version: 9n,
      commit_version: 10n,
      materialized: false,
      visibility: null,
    } },
  // transaction-info-committed-visible (18 bytes): 84 = fixmap(4), 00 02,
  // 01 a9 "committed" (11), 07 c3, 08 00 (Visible = bare unit id 0).
  // Recount #1: 1 + 2 + 11 + 2 + 2 = 18. Recount #2: 36 hex digits, even.
  { name: 'transaction-info-committed-visible', type: 'TransactionInfo', expected: {
      tx_id: 2n,
      status: 'committed',
      reason: null,
      abort_code: null,
      error: null,
      snapshot_version: null,
      commit_version: null,
      materialized: true,
      visibility: 'visible',
    } },
  // transaction-info-committed-pending (26 bytes): 84 = fixmap(4), 00 03,
  // 01 a9 "committed" (11), 07 c3, 08 81 01 83 00 05 01 06 02 00 (Pending =
  // one-entry map {1: map3{0:5, 1:6, 2:0}}); 1 + 2 + 11 + 2 + 10 = 26, 52 hex.
  { name: 'transaction-info-committed-pending', type: 'TransactionInfo', expected: {
      tx_id: 3n,
      status: 'committed',
      reason: null,
      abort_code: null,
      error: null,
      snapshot_version: null,
      commit_version: null,
      materialized: true,
      visibility: { variant: 'pending', visible_through: 5, blocking_version: 6, reason: 'timeout' },
    } },
];
