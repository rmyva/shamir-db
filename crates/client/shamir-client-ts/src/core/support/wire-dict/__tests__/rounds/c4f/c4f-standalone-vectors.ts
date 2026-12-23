/**
 * Round C4f (task #2115) standalone accept vectors — the five base58
 * `RecordId`-member types (`SchemaMigrationTarget`, `DdlOpStatus`,
 * `DropIndexOp`, `RenameIndexOp`, `CorruptRecordRef`), DATA ONLY.
 *
 * Two kinds of frame live here. The direct golden components are exact
 * Rust oracle literals, cited per row (ZERO_ID, corrupt_record_ref_tests.rs
 * lines 13-16; PREFIXED_ID, lines 17-26; `fixed_id`, record_id_string_tests.rs
 * lines 27-28; STATUS_NUMERIC, schema_migration_admin_op_tests.rs lines
 * 177-185; the oracle-pinned slice/root samples per row below). The derived
 * numeric/composed frames (the DbResponse root wrappers and the hand-
 * assembled base58 maps) are NOT pre-existing Rust hex literals — they are
 * hand-composed, and each is checked against the REAL `wire_encode` by the
 * shared Rust vector test (the Rust dispatcher re-encodes every row).
 * Every frame is recounted twice in the comments; the roundtrip test logic
 * lives in
 * `c4f-base58.test.ts` and the drift/mirror controls in
 * `c4f-controls.test.ts`. `C4F_NESTED_ACCEPT_VECTORS` is the exportable
 * `NestedAcceptRow` table spread into `root/__tests__/
 * root-nested-standalone.test.ts` (one import + one spread line, item 1).
 * Round item 5 appended the shared JSON rows, so the table now carries all
 * 23 round-C4f standalone frames (22 newly added JSON accepts plus the
 * pre-existing `corrupt-record-ref-zero-id` row; the fixture exhaustiveness
 * check requires every JSON-backed standalone accept row).
 */

import type { NestedAcceptRow } from '../../../ids/__tests__/standalone-c4-vectors.js';

/** One local round-C4f accept frame (the shared JSON rows of item 5 are
 * these exact `hex` values). */
export interface C4FAcceptFrame {
  readonly name: string;
  readonly type: string;
  readonly hex: string;
}

/** The canonical base58 texts used across the round. The all-zero id is one
 * '1' per leading zero byte (16 of them; oracle ZERO_ID,
 * corrupt_record_ref_tests.rs lines 13-16, and STATUS_NUMERIC,
 * schema_migration_admin_op_tests.rs lines 177-185). The id with raw bytes
 * 0x01..=0x10 encodes to `8DfbjXLth7APvt3qQPgtf` (21 chars;
 * record_id_string_tests.rs `fixed_id` comment, lines 27-28). The id with raw
 * bytes 00 00 00 00 'a' 'b' 'c' 00*9 encodes to `11112qb7QVGhe5DExwxrj` (21
 * chars; PREFIXED_ID comment, corrupt_record_ref_tests.rs lines 17-26). All
 * three were recomputed twice by independent base58btc algorithms. */
export const C4F_ZERO_ID = '1111111111111111';
export const C4F_FIXED_ID = '8DfbjXLth7APvt3qQPgtf';
export const C4F_PREFIXED_ID = '11112qb7QVGhe5DExwxrj';

/**
 * The 21 accept frames of the round: the eight item-1 base58 frames, the two
 * item-2 `ActivityPage` pages and the eleven item-3 `SelectExpr` frames.
 * Byte recounts sit beside each row. (The nested table at the end of this
 * file carries all 23 round-C4f standalone rows: these 21 plus the two
 * item-4 status frames.)
 */
export const C4F_ACCEPT_FRAMES: readonly C4FAcceptFrame[] = [
  // schema-migration-target-zero (19 bytes): map(1) {0: str16} — the exact
  // oracle target payload of STATUS_NUMERIC
  // (schema_migration_admin_op_tests.rs lines 177-185: `81 00 b0` + 16 ASCII
  // '1'). Recount #1: 1 (81) + 1 (00) + 1 (b0) + 16 = 19 bytes. Recount #2:
  // 38 hex digits, even.
  { name: 'schema-migration-target-zero', type: 'SchemaMigrationTarget', hex: '8100b031313131313131313131313131313131' },
  // corrupt-record-ref-zero — the SHARED JSON vector
  // `corrupt-record-ref-zero-id` (family CorruptRecordRef, oracle ZERO_ID,
  // corrupt_record_ref_tests.rs lines 13-16): 82 (1) + 00 (1) + a5 +
  // "users" (6) + 01 (1) + b0 (1) + 16 = 26 bytes. Recount #2: 52 hex
  // digits, even (identical to the committed shared JSON row).
  { name: 'corrupt-record-ref-zero-id', type: 'CorruptRecordRef', hex: '8200a5757365727301b031313131313131313131313131313131' },
  // corrupt-record-ref-prefixed — oracle PREFIXED_ID (lines 29-32):
  // 82 (1) + 00 (1) + a5 "users" (6) + 01 (1) + b5 (1) + 21 chars = 31
  // bytes. Recount #2: 62 hex digits, even.
  { name: 'corrupt-record-ref-prefixed', type: 'CorruptRecordRef', hex: '8200a5757365727301b531313131327162375156476865354445787778726a' },
  // drop-index-op-absent-request-id (10 bytes): map(3) — hmac (None) and
  // if_exists (false) are SKIPPED (skip_serializing_if), request_id (None)
  // is SKIPPED; entries 00 "i" (3) / 01 "t" (3) / 02 "r" (3). Recount #1:
  // 1 + 3 + 3 + 3 = 10. Recount #2: 20 hex digits, even.
  { name: 'drop-index-op-absent-request-id', type: 'DropIndexOp', hex: '8300a16901a17402a172' },
  // drop-index-op-present-request-id (33 bytes): map(4) — the three string
  // entries (9) + 05 b5 + 21 chars (23). Recount #1: 1 + 9 + 1 + 1 + 21 =
  // 33. Recount #2: 66 hex digits, even.
  { name: 'drop-index-op-present-request-id', type: 'DropIndexOp', hex: '8400a16901a17402a17205b5384466626a584c7468374150767433715150677466' },
  // rename-index-op-absent-request-id (13 bytes): map(4) — 00 "i" / 01 "j" /
  // 02 "t" / 03 "r", each 3 bytes. Recount #1: 1 + 4×3 = 13. Recount #2:
  // 26 hex digits, even.
  { name: 'rename-index-op-absent-request-id', type: 'RenameIndexOp', hex: '8400a16901a16a02a17403a172' },
  // rename-index-op-present-request-id (36 bytes): map(5) — the four string
  // entries (12) + 05 b5 + 21 chars (23). Recount #1: 1 + 12 + 23 = 36.
  // Recount #2: 72 hex digits, even.
  { name: 'rename-index-op-present-request-id', type: 'RenameIndexOp', hex: '8500a16901a16a02a17403a17205b5384466626a584c7468374150767433715150677466' },
  // ddl-op-status (28 bytes): map(3) — 00 b5 + 21 chars (23), 01 + the bare
  // unit id `0a` of DdlOpKind::Other (oracle ddl_op_kind_tests.rs bare id
  // 0x0a), 02 00 (the bare unit id of in_progress). Recount #1:
  // 1 + 1 + 1 + 21 + 1 + 1 + 1 + 1 = 28. Recount #2: 56 hex digits, even.
  { name: 'ddl-op-status', type: 'DdlOpStatus', hex: '8300b5384466626a584c7468374150767433715150677466010a0200' },
  // ── Round C4f item 2: the slice-level `ActivityPage` accept frames (the
  // standalone goldens; their JSON rows join in item 5). Derivation: the
  // indexed member map {0: rows} with `continuation: None` SKIPPED
  // (activity_page.rs lines 7-16) and the exact `ActivityRow` Session
  // golden (activity_row_tests.rs lines 103-110).
  // activity-page-empty (3 bytes): map(1) {0: fixarray(0)}. Recount #1:
  // 1 + 1 + 1 = 3. Recount #2: 6 hex digits, even.
  { name: 'activity-page-empty', type: 'ActivityPage', hex: '810090' },
  // activity-page-session-row (22 bytes): map(1) {0: fixarray(1) + the
  // 19-byte Session row golden}. Recount #1: 3 + 19 = 22. Recount #2:
  // 6 + 38 = 44 hex digits, even.
  { name: 'activity-page-session-row', type: 'ActivityPage', hex: '810091810087000101a16102a1740302040305040605' },
  // ── Round C4f item 3: the slice-level `SelectExpr` accept frames. Every
  // frame is the EXACT numeric literal of the converted oracle
  // `converted/read_side/tagged/select_expr_tests.rs` (the Add/Sub/Mul/Div
  // goldens at lines 49-113 share the body `82 00 <Field x> 01 <Field y>`
  // with `Field x` = `81 04 81 00 91 01`, `Field y` = `... 02`; the
  // Literal goldens at lines 137-223 ride the already-slice
  // `SelectExprValue`). The `nested` frame is the same pinned composition
  // rule one level deeper (inner Add over the two pinned Field frames).
  // select-expr-add-fields (17 bytes): 81 00 | 82 00 [Field 1] 01 [Field 2].
  // Recount #1: 2 + 1 + 1 + 6 + 1 + 6 = 17. Recount #2: 34 hex digits, even.
  { name: 'select-expr-add-fields', type: 'SelectExpr', hex: '8100820081048100910101810481009102' },
  // select-expr-sub-fields (17 bytes): the Add golden with id 01 (oracle
  // lines 72-85). Recount #1: 2 + 1 + 1 + 6 + 1 + 6 = 17. Recount #2: 34 hex
  // digits, even.
  { name: 'select-expr-sub-fields', type: 'SelectExpr', hex: '8101820081048100910101810481009102' },
  // select-expr-mul-fields (17 bytes): id 02 (oracle lines 86-99). Recount
  // #1: 2 + 1 + 1 + 6 + 1 + 6 = 17. Recount #2: 34 hex digits, even.
  { name: 'select-expr-mul-fields', type: 'SelectExpr', hex: '8102820081048100910101810481009102' },
  // select-expr-div-fields (17 bytes): id 03 (oracle lines 100-113).
  // Recount #1: 2 + 1 + 1 + 6 + 1 + 6 = 17. Recount #2: 34 hex digits, even.
  { name: 'select-expr-div-fields', type: 'SelectExpr', hex: '8103820081048100910101810481009102' },
  // select-expr-field (6 bytes): the Field golden (oracle lines 114-121:
  // `81 04 81 00 91 01`). Recount #1: 6. Recount #2: 12 hex digits,
  // even.
  { name: 'select-expr-field', type: 'SelectExpr', hex: '810481009101' },
  // select-expr-literal-null (5 bytes): `81 05 81 00 00` (oracle lines
  // 139-150). Recount #1: 5. Recount #2: 10 hex digits, even.
  { name: 'select-expr-literal-null', type: 'SelectExpr', hex: '8105810000' },
  // select-expr-literal-bool-true (7 bytes): `81 05 81 00 81 01 c3`
  // (oracle lines 152-163). Recount #1: 7. Recount #2: 14 hex digits,
  // even.
  { name: 'select-expr-literal-bool-true', type: 'SelectExpr', hex: '810581008101c3' },
  // select-expr-literal-int-5 (7 bytes): `81 05 81 00 81 02 05` (oracle
  // lines 165-177). Recount #1: 7. Recount #2: 14 hex digits, even.
  { name: 'select-expr-literal-int-5', type: 'SelectExpr', hex: '81058100810205' },
  // select-expr-literal-float-1-5 (15 bytes): `81 05 81 00 81 03 cb 3f f8
  // 00 00 00 00 00 00` (oracle lines 179-193; f64 1.5 = 3ff8000000000000).
  // Recount #1: 7 + 8 = 15. Recount #2: 30 hex digits, even.
  { name: 'select-expr-literal-float-1-5', type: 'SelectExpr', hex: '810581008103cb3ff8000000000000' },
  // select-expr-literal-string-x (8 bytes): `81 05 81 00 81 04 a1 78`
  // (oracle lines 195-206). Recount #1: 8. Recount #2: 16 hex digits,
  // even.
  { name: 'select-expr-literal-string-x', type: 'SelectExpr', hex: '810581008104a178' },
  // select-expr-nested (28 bytes): Add(Field 1, Sub(Field 2, Field 1)) —
  // the pinned composition of the Add frame shape with the inner Sub frame
  // (inner variant id `01`); the recursion is bounded by the generated
  // graph's own SLICE_DEPTH_BUDGET (`root/nested.ts`), never by input.
  // Recount #1: 2 (outer Add enum prefix) + 1 (payload map header) + 1 (left
  // key) + 6 (Field 1) + 1 (right key) + 17 (inner Sub) = 28. Recount #2:
  // 56 hex digits, even.
  { name: 'select-expr-nested', type: 'SelectExpr', hex: '81008200810481009101018101820081048100910201810481009101' },
];


/** One local round-C4f ROOT frame (item 2): a `DbResponse` one-entry
 * variant map `{variant_id: payload}` — the grammar oracle #3 of
 * `converted/roots_side/response_tests.rs` lines 431-447 pins (`0x81` +
 * the declaration-index id byte) — with the named form the root codec
 * produces/consumes. */
export interface C4FRootFrame {
  readonly name: string;
  readonly hex: string;
  readonly expected: Record<string, unknown>;
}

/** The exact ActivityRow Session golden of
 * `converted/admin_side/activity_row_tests.rs` lines 103-110 (`81 00 87 00
 * 01 01 a1 61 02 a1 74 03 02 04 03 05 04 06 05`), reused verbatim inside
 * the page frames below. Recount #1: 19 bytes as printed. Recount #2: 38
 * hex digits, even (byte-identical to the committed `activity-row-session`
 * standalone golden). */
export const C4F_SESSION_ROW_HEX = '810087000101a16102a1740302040305040605';

/** The named form the slice codec decodes `C4F_SESSION_ROW_HEX` into
 * (pinned by the committed `activity-row-session` standalone row). */
export const C4F_SESSION_ROW_VALUE = {
  variant: 'session',
  session_handle: 1,
  user: 'a',
  transport: 't',
  created_at_ns: 2,
  idle_ns: 3,
  open_transactions: 4,
  open_cursors: 5,
} as const;

// ── Round C4f item 4: the status-side hand-derived frames. EVERY byte is
// derived from the FIXED root-oracle sample `DbResponse::Status { status:
// operator_status() }` (`converted/roots_side/response_tests.rs`
// lines 72-107 builder, lines 353-358 sample, variant id 26; the oracle's
// checks #2/#3/#4 run the REAL encoder over exactly this value). Member
// grammars are already-pinned goldens/types: `DurabilityOverride::default()`
// = the empty map `80` (`repo_ops_tests.rs` ALTER_WITH_DEFAULT_DURABILITY
// line 70, CREATE_FULL member id 5 line 51); `StatusWal` = the shared JSON
// vector `status-wal-canonical` grammar (map(11) `8b`, keys 00..0a in
// declaration order); unit-variant enums are the bare declaration index
// (`unchanged` = 02, `follower` = 00, the already-slice
// `StatusStampOutcome`/`StatusRole`); an Option member WITHOUT
// `skip_serializing_if` writes `None` as nil (`stored`, `age`) and `Some`
// as the inner value (`node_id`, `receipt_age_ns`). Round item 5 appended
// these hexes to the shared JSON fixture and the Rust vector test
// re-encodes them with the REAL `wire_encode`.

/** The 23-byte `StatusWal` frame of the sample (watermark 10,
 * recoverable_through 9, pending 1, first_pending_version 10,
 * first_pending_age_ns 3, sync_now_calls 2, sync_rounds 2, coalesced 0,
 * errors 0, duration 100 = 0x64, backend_mem false = c2). Recount #1:
 * 1 (8b) + 11×2 = 23 bytes. Recount #2: 46 hex digits, even. */
export const C4F_STATUS_WAL_HEX = '8b00c2010a02090301040a050306020702080009000a64';
/** The 18-byte `StatusReplication` frame of the sample: map(5) {0: "db0",
 * 1: "main", 2: 0, 3: nil (age None), 4: 7}. Recount #1: 1 + 5 + 6 + 2 + 2
 * + 2 = 18 bytes. Recount #2: 36 hex digits, even. */
export const C4F_STATUS_REPLICATION_HEX = '8500a364623001a46d61696e020003c00407';
/** The 40-byte `StatusRepository` frame of the sample: map(5) {0: "db0",
 * 1: "main", 2: `DurabilityOverride::default()` = `80`, 3: nil (stored
 * None), 4: the 23-byte StatusWal frame}. Recount #1: 1 + 5 + 6 + 2 + 2 +
 * (1 + 23) = 40 bytes. Recount #2: 80 hex digits, even. */
export const C4F_STATUS_REPOSITORY_HEX =
  '8500a364623001a46d61696e028003c004' + C4F_STATUS_WAL_HEX;
/** The 91-byte `OperatorStatus` frame of the sample: map(8) {0: "0.0.0-test"
 * (10 chars, aa), 1: 1, 2: unchanged = 02, 3: 42 = 2a, 4: follower = 00,
 * 5: "node-a" (6 chars, a6; `Some` writes the string), 6: fixarray(1) +
 * the 18-byte StatusReplication frame, 7: fixarray(1) + the 40-byte
 * StatusRepository frame}. Recount #1: 1 + 12 + 2 + 2 + 2 + 2 + 8 + 20 +
 * 42 = 91 bytes. Recount #2: 182 hex digits, even. */
export const C4F_OPERATOR_STATUS_HEX =
  '8800aa302e302e302d7465737401010202032a040005a66e6f64652d610691' +
  C4F_STATUS_REPLICATION_HEX +
  '0791' + C4F_STATUS_REPOSITORY_HEX;

/** The named-form `StatusWal` value the slice codec decodes
 * `C4F_STATUS_WAL_HEX` into (the sample builder values,
 * response_tests.rs lines 92-104). */
export const C4F_STATUS_WAL_VALUE = {
  backend_mem: false,
  watermark_w: 10,
  recoverable_through: 9,
  pending_versions: 1,
  first_pending_version: 10,
  first_pending_age_ns: 3,
  sync_now_calls: 2,
  sync_rounds: 2,
  sync_coalesced: 0,
  sync_errors: 0,
  sync_duration_ns: 100,
} as const;

/** The named-form `DurabilityOverride` value the adapter decodes the empty
 * map `80` into (all four keys present, all `null` — see
 * `adapters/impl/c4c2/durability-override.ts` `DurabilityOverrideValue`). */
export const C4F_DURABILITY_DEFAULT_VALUE = {
  wal_commit: null,
  wal_retention_max_bytes: null,
  on_wal_retention_exceeded: null,
  replication_serve: null,
} as const;

/** The named-form `StatusRepository` value of the sample frame. */
export const C4F_STATUS_REPOSITORY_VALUE = {
  db: 'db0',
  repo: 'main',
  effective: C4F_DURABILITY_DEFAULT_VALUE,
  stored: null,
  wal: C4F_STATUS_WAL_VALUE,
} as const;

/** The named-form `OperatorStatus` value of the sample frame. */
export const C4F_OPERATOR_STATUS_VALUE = {
  server_version: '0.0.0-test',
  format_epoch: 1,
  stamp_outcome: 'unchanged',
  uptime_ms: 42,
  role: 'follower',
  node_id: 'node-a',
  replication: [{ db: 'db0', repo: 'main', gap_versions_merged: 0, age: null, receipt_age_ns: 7 }],
  repositories: [C4F_STATUS_REPOSITORY_VALUE],
} as const;

/**
 * Item 2: the hand-derived ROOT frames for the three new `DbResponse`
 * variants. Derivation rules, each pinned elsewhere:
 * - the root one-entry map `81 <variant_id>` (response_tests.rs #3, lines
 *   431-447);
 * - `activity_page` is variant id 11 over `ActivityPage { page }`
 *   (response_tests.rs lines 236-241; snapshot `wire-dictionary.json`
 *   DbResponse.ActivityPage), whose payload member map is `{0: page}`;
 * - `ddl_op_status` is variant id 24 over `DdlOpStatus { status }`
 *   (response_tests.rs lines 332-344), `status` an `Option` member WITHOUT
 *   `skip_serializing_if` — `None` writes nil (`81 00 c0`), `Some` writes
 *   the slice frame (the item-1 oracle-pinned `ddl-op-status` frame);
 * - an `ActivityPage` writes `rows` (member 0, a `Vec` array) and SKIPS
 *   `continuation` when `None` (`skip_serializing_if = Option::is_none`,
 *   activity_page.rs line 14), so the empty page is exactly `81 00 90`.
 * Every frame is recounted twice beside its row; round item 5 appended
 * these hexes to the shared JSON fixture and the Rust vector test
 * re-encodes them with the REAL `wire_encode`.
 */
export const C4F_ROOT_FRAMES: readonly C4FRootFrame[] = [
  // activity-page-empty (7 bytes): 81 0b = root map {11 (activity_page)},
  // 81 00 = payload map {0: the `ActivityPage` member}, then the 3-byte
  // ActivityPage frame 81 00 90 (map(1) {0: fixarray(0)}; `continuation:
  // None` is SKIPPED). Recount #1: 2+2+3 = 7. Recount #2: 4 + 3 = 7 bytes,
  // 14 hex digits, even.
  { name: 'dbresponse-activity-page-empty', hex: '810b8100810090', expected: {
      kind: 'activity_page',
      page: { rows: [], continuation: null },
    } },
  // activity-page-session-row (26 bytes): the four header bytes 81 0b 81 00
  // as above, then the 3-byte ActivityPage wrapper 81 00 91 (81 00 = the
  // ActivityPage map member 0, 91 = the rows fixarray(1)) + the exact
  // 19-byte Session row golden. Recount #1: 4 + 3 + 19 = 26. Recount #2:
  // 8 + 6 + 38 = 52 hex digits, even.
  { name: 'dbresponse-activity-page-session-row',
    hex: '810b8100810091' + C4F_SESSION_ROW_HEX,
    expected: {
      kind: 'activity_page',
      page: { rows: [C4F_SESSION_ROW_VALUE], continuation: null },
    } },
  // ddl-op-status-some (32 bytes): 81 18 = root map {24 (ddl_op_status)},
  // 81 00 = payload map {0: Some(...)}, then the item-1 oracle-pinned
  // 28-byte `DdlOpStatus` slice frame (op_id = C4F_FIXED_ID base58 text,
  // kind = DdlOpKind::Other (the bare unit id 0x0a of oracle
  // ddl_op_kind_tests.rs), state = in_progress; record_id_string_
  // tests.rs lines 76-104 pin the member values against the REAL encoder).
  // Recount #1: 2 + 2 + 28 = 32. Recount #2: 8 + 56 = 64 hex digits, even.
  { name: 'dbresponse-ddl-op-status-some',
    hex: '811881008300b5384466626a584c7468374150767433715150677466010a0200',
    expected: {
      kind: 'ddl_op_status',
      status: { op_id: C4F_FIXED_ID, kind: 'other', state: 'in_progress' },
    } },
  // ddl-op-status-none (5 bytes): 81 18 | 81 00 c0 — the Option member has
  // NO skip predicate, so `None` is WRITTEN as nil. Recount #1:
  // 1+1+1+1+1 = 5. Recount #2: 10 hex digits, even.
  { name: 'dbresponse-ddl-op-status-none', hex: '81188100c0', expected: {
      kind: 'ddl_op_status',
      status: null,
    } },
  // status-sample (95 bytes): 81 1a = root map {26 (status)}, 81 00 =
  // payload map {0: the OperatorStatus member}, then the 91-byte
  // `C4F_OPERATOR_STATUS_HEX` frame (the root-oracle sample variant id 26,
  // response_tests.rs lines 353-358). Recount #1: 4 + 91 = 95 bytes.
  // Recount #2: 8 + 182 = 190 hex digits, even.
  { name: 'dbresponse-status-sample', hex: '811a8100' + C4F_OPERATOR_STATUS_HEX, expected: {
      kind: 'status',
      status: C4F_OPERATOR_STATUS_VALUE,
    } },
];

/**
 * Item 4 standalone accept frames (their JSON rows exist since item 5, so
 * they ARE rows of `C4F_NESTED_ACCEPT_VECTORS` at the end of this file).
 */
export const C4F_STATUS_ACCEPT_FRAMES: readonly C4FAcceptFrame[] = [
  // status-repository-sample (40 bytes): `C4F_STATUS_REPOSITORY_HEX`.
  // Recount #2: 80 hex digits, even.
  { name: 'status-repository-sample', type: 'StatusRepository', hex: C4F_STATUS_REPOSITORY_HEX },
  // operator-status-sample (91 bytes): `C4F_OPERATOR_STATUS_HEX`. Recount
  // #2: 182 hex digits, even.
  { name: 'operator-status-sample', type: 'OperatorStatus', hex: C4F_OPERATOR_STATUS_HEX },
];

/**
 * The exportable named-form rows — round item 5 appended the shared JSON
 * rows for every frame of the round, so this table (declared AFTER the
 * named-form value constants it references) carries ALL 23 round frames
 * (22 newly added JSON accepts plus the pre-existing
 * `corrupt-record-ref-zero-id` row; each `name`/`type`/`hex` triple matches its shared JSON row; the named
 * forms are pinned by `c4f-base58.test.ts`). Spread source for
 * `root/__tests__/root-nested-standalone.test.ts`.
 */
export const C4F_NESTED_ACCEPT_VECTORS: ReadonlyArray<NestedAcceptRow> = [
  // corrupt-record-ref-zero — the SHARED JSON vector
  // `corrupt-record-ref-zero-id` (oracle ZERO_ID,
  // corrupt_record_ref_tests.rs lines 13-16): 82 (1) + 00 (1) + a5 "users"
  // (6) + 01 (1) + b0 (1) + 16 = 26 bytes. Recount #2: 52 hex digits, even.
  { name: 'corrupt-record-ref-zero-id', type: 'CorruptRecordRef', expected: {
      table: 'users',
      id: C4F_ZERO_ID,
    } },
  // schema-migration-target-zero — the STATUS_NUMERIC target payload
  // (schema_migration_admin_op_tests.rs lines 177-185): 19 bytes, 38 hex
  // digits, even.
  { name: 'schema-migration-target-zero', type: 'SchemaMigrationTarget', expected: {
      database_identity: C4F_ZERO_ID,
    } },
  // corrupt-record-ref-prefixed — oracle PREFIXED_ID (lines 29-32): 31
  // bytes, 62 hex digits, even.
  { name: 'corrupt-record-ref-prefixed', type: 'CorruptRecordRef', expected: {
      table: 'users',
      id: C4F_PREFIXED_ID,
    } },
  // drop-index-op-absent-request-id — 10 bytes, 20 hex digits, even.
  { name: 'drop-index-op-absent-request-id', type: 'DropIndexOp', expected: {
      drop_index: 'i', table: 't', repo: 'r', hmac: null, if_exists: false, request_id: null,
    } },
  // drop-index-op-present-request-id — 33 bytes, 66 hex digits, even.
  { name: 'drop-index-op-present-request-id', type: 'DropIndexOp', expected: {
      drop_index: 'i', table: 't', repo: 'r', hmac: null, if_exists: false, request_id: C4F_FIXED_ID,
    } },
  // rename-index-op-absent-request-id — 13 bytes, 26 hex digits, even.
  { name: 'rename-index-op-absent-request-id', type: 'RenameIndexOp', expected: {
      rename_index: 'i', to: 'j', table: 't', repo: 'r', if_exists: false, request_id: null,
    } },
  // rename-index-op-present-request-id — 36 bytes, 72 hex digits, even.
  { name: 'rename-index-op-present-request-id', type: 'RenameIndexOp', expected: {
      rename_index: 'i', to: 'j', table: 't', repo: 'r', if_exists: false, request_id: C4F_FIXED_ID,
    } },
  // ddl-op-status — 28 bytes, 56 hex digits, even.
  { name: 'ddl-op-status', type: 'DdlOpStatus', expected: {
      op_id: C4F_FIXED_ID,
      kind: 'other',
      state: 'in_progress',
    } },
  // activity-page-empty — 3 bytes, 6 hex digits, even.
  { name: 'activity-page-empty', type: 'ActivityPage', expected: {
      rows: [],
      continuation: null,
    } },
  // activity-page-session-row — 22 bytes, 44 hex digits, even.
  { name: 'activity-page-session-row', type: 'ActivityPage', expected: {
      rows: [C4F_SESSION_ROW_VALUE],
      continuation: null,
    } },
  // select-expr-add-fields — 17 bytes, 34 hex digits, even.
  { name: 'select-expr-add-fields', type: 'SelectExpr', expected: {
      variant: 'add',
      left: { variant: 'field', path: [1] },
      right: { variant: 'field', path: [2] },
    } },
  // select-expr-sub-fields — 17 bytes, 34 hex digits, even.
  { name: 'select-expr-sub-fields', type: 'SelectExpr', expected: {
      variant: 'sub',
      left: { variant: 'field', path: [1] },
      right: { variant: 'field', path: [2] },
    } },
  // select-expr-mul-fields — 17 bytes, 34 hex digits, even.
  { name: 'select-expr-mul-fields', type: 'SelectExpr', expected: {
      variant: 'mul',
      left: { variant: 'field', path: [1] },
      right: { variant: 'field', path: [2] },
    } },
  // select-expr-div-fields — 17 bytes, 34 hex digits, even.
  { name: 'select-expr-div-fields', type: 'SelectExpr', expected: {
      variant: 'div',
      left: { variant: 'field', path: [1] },
      right: { variant: 'field', path: [2] },
    } },
  // select-expr-field is owned ONCE, by the C4k table
  // (c4j/c4k-standalone-vectors.ts) — the combined standalone table must
  // carry every shared-vector name exactly once, so the C4f copy of the
  // row was removed (the C4f hex frame above stays, C4F_ACCEPT_FRAMES).
  // select-expr-literal-null — 5 bytes, 10 hex digits, even.
  { name: 'select-expr-literal-null', type: 'SelectExpr', expected: {
      variant: 'literal',
      value: 'Null',
    } },
  // select-expr-literal-bool-true — 7 bytes, 14 hex digits, even.
  { name: 'select-expr-literal-bool-true', type: 'SelectExpr', expected: {
      variant: 'literal',
      value: { variant: 'Bool', '0': true },
    } },
  // select-expr-literal-int-5 — 7 bytes, 14 hex digits, even.
  { name: 'select-expr-literal-int-5', type: 'SelectExpr', expected: {
      variant: 'literal',
      value: { variant: 'Int', '0': 5 },
    } },
  // select-expr-literal-float-1-5 — 15 bytes, 30 hex digits, even.
  { name: 'select-expr-literal-float-1-5', type: 'SelectExpr', expected: {
      variant: 'literal',
      value: { variant: 'Float', '0': 1.5 },
    } },
  // select-expr-literal-string-x — 8 bytes, 16 hex digits, even.
  { name: 'select-expr-literal-string-x', type: 'SelectExpr', expected: {
      variant: 'literal',
      value: { variant: 'String', '0': 'x' },
    } },
  // select-expr-nested — 28 bytes, 56 hex digits, even.
  { name: 'select-expr-nested', type: 'SelectExpr', expected: {
      variant: 'add',
      left: { variant: 'field', path: [1] },
      right: { variant: 'sub', left: { variant: 'field', path: [2] }, right: { variant: 'field', path: [1] } },
    } },
  // status-repository-sample — 40 bytes, 80 hex digits, even.
  { name: 'status-repository-sample', type: 'StatusRepository', expected: C4F_STATUS_REPOSITORY_VALUE },
  // operator-status-sample — 91 bytes, 182 hex digits, even.
  { name: 'operator-status-sample', type: 'OperatorStatus', expected: C4F_OPERATOR_STATUS_VALUE },
];
