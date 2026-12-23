/**
 * The CLOSED seed lists, pinned defaults and alias tables of the nested-slice generator
 * (`./generate-nested.ts`), split out of it to keep both files within the 1000-line limit.
 * Every list here is closed and fail-closed: a type or fact outside it is never selected.
 * The independent mirrors of the drift tests (`ids/__tests__/`) repeat these lists on
 * purpose and must agree with them line by line.
 */

/** Pinned `default = "fn"` values (see the module doc). */
export const DEFAULT_FNS: Readonly<Record<string, string>> = {
  default_repo: "'main'",
  default_query_version: '0',
  // Round C4c-1: the ten `BatchLimits` default functions of
  // `src/ops/batch/req/batch_limits.rs`, pinned byte for byte by the
  // `LIMITS_NUMERIC`/`LIMITS_NAMED` goldens of
  // `converted/roots_side/execute_oracle_tests.rs` (lines 200-220, asserted
  // at lines 618-632: fixmap 0x8a, ten members, 41/195 bytes).
  default_max_queries: '50',
  default_max_dependency_depth: '10',
  default_max_execution_time_secs: '30',
  default_max_result_size: '10485760',
  default_max_nesting_depth: '4',
  default_max_iterations: '1000',
  default_max_total_queries: '10000',
  default_max_total_work: '1000000',
  default_max_page_size: '100000',
  default_max_offset: '1000000',
  // Round C4k remainder: `default_select` (`read/core/read_query.rs` 51-53:
  // `Select::all()`), pinned byte for byte by the `Select::all()` sub-frame
  // of the ReadQuery goldens (`read_query_tests.rs` NUMERIC bytes 10-15
  // `82 00 91 00 01 c2` and the FULL frame).
  default_select: "{ items: ['all'], distinct: false }",
};

/**
 * Round C4c-1: the closed member-type alias table for snapshot-foreign type
 * texts. `FieldPath` is a plain `pub type FieldPath = Vec<String>` alias
 * (`read/core/field_path.rs:2`) and is NOT a snapshot type, so the
 * fail-closed generator cannot resolve it from `snapshot.types`; the alias
 * is pinned by the `AggregateField` goldens (the `Field` payload is a bare
 * string array: `0x91 0xa1 78` for `["x"]` and `0x90` for the empty vector,
 * `converted/read_side/untagged/aggregate_field_tests.rs` lines 15-27).
 * NOTE: the alias is admitted through `memberTag` (seeded-enum variant
 * members) AND — since round C4gh, proven by the `OrderByItem`/`OrderBy`
 * exact-byte goldens (`converted/read_side/clause/order_by_tests.rs` lines
 * 19-34: the `field` member at key 0 is a bare string array; lines 75-86 pin
 * the omitted-direction default decode and canonical re-encode) — in the
 * PLAIN STRUCT membership check below; before C4gh a plain struct member of
 * type `FieldPath` kept its struct OUT of the slice.
 */
export const MEMBER_TYPE_ALIASES: Readonly<Record<string, string>> = {
  FieldPath: 'string-array', IdPath: 'u64-array',
};

/** Fixed-size string array `[String; N]` (round C4c-1, `ResourceRef`). */
export const FIXED_STRING_ARRAY = /^\[String; (\d+)\]$/;

/**
 * Round C4d: fixed-size BYTE array `[u8; N]` — the member grammar is a
 * msgpack ARRAY of N unsigned 0..255 integers (NOT a bin frame), pinned by
 * the `SchemaMigrationPredecessor` checksum goldens
 * (`schema_migration_admin_op_tests.rs` `PLAN_NUMERIC` lines 191-199:
 * `02 dc 00 20` + 32 zero bytes, and `NAMED_APPLY` lines 133-135: the
 * named `dc 00 20` array16 form). The tag is `byte-array` with the pinned
 * `len`; a struct whose membership rides it joins ONLY behind
 * `STRUCT_ORACLE_SEEDS`.
 */
export const FIXED_BYTE_ARRAY = /^\[u8; (\d+)\]$/;

/**
 * The CLOSED seed list of the ADAPTER-OWNED types: hand-written types whose exact numeric
 * bytes a converted oracle pins with EXACT golden literals (each entry's comment cites it)
 * but whose byte rule is bespoke and can never be expressed by the table grammar, so they
 * join the generated `SLICE_ADAPTERS` family instead of the derived tables. Struct members
 * of an adapter-owned base type ride the closed `ADAPTER_MEMBER_STRUCT_SEEDS` gate below.
 */

export const ADAPTER_ORACLE_SEEDS: ReadonlySet<string> = new Set([
  // Keep the oracle list in snapshot key order for readability.
  // `DurabilityOverride` IS adapter-owned: its converted oracle pins exact
  // golden literals (repo_ops_tests.rs lines 59-67, 70, 75-81, asserted at
  // lines 141-144 and 153-178); see the note above.
  'DurabilityOverride',
  'TableRef',
  'TransactionInfo',
  // Round C4c-2 continuation: the `record_id_wire` fixed 16-byte bin form
  // (`crates/query/shamir-query-types/src/wire/db_message.rs` lines 375-420)
  // — see the exclusion note above for the superseded decision.
  'RecordId',
  // Round C4e: the Filter strongly connected component's two hand-written
  // enums — see the seed-rule notes in the doc comment above for the
  // pinning oracles (`converted/read_side/filter/`).
  'Filter',
  'FilterValue',
  // Round C4d: the three hand-written admin requests, each pinned by exact
  // golden literals in its converted oracle —
  // `converted/admin_side/requests/list_activity_req_tests.rs`
  // (NUMERIC line 15, NUMERIC_WITHOUT_OPTIONS line 16,
  // NUMERIC_WITHOUT_LIMIT line 17, NUMERIC_WITHOUT_CONTINUATION line 18 and
  // the declaration-index grid at lines 106-110),
  // `list_shape_stats_req_tests.rs` (NUMERIC_WITH_LIMIT line 13,
  // NUMERIC_WITHOUT_LIMIT line 14) and `reset_shape_stats_req_tests.rs`
  // (NUMERIC line 12). Wire mode is a derived `Wire` struct with
  // `deny_unknown_fields` (list_activity_req.rs lines 88-100).
  'ListActivityReq',
  'ListShapeStatsReq',
  'ResetShapeStatsReq',
  // Round C4hi: the external serde_bytes `ByteBuf` hand-written struct —
  // its wire form is the RAW msgpack `bin` frame (no keys), pinned by the
  // exact golden literals of
  // `converted/batch_side/small_ops/byte_buf_tests.rs` (`BIN8_TWO` line 14,
  // the empty/255/256 boundary grid lines 27-52 and the JSON-vector pin
  // lines 56-72; rejections lines 75-89). The adapter owns ONLY the bin
  // form (`impl/c4hi/byte-buf.ts`).
  'ByteBuf',
  // Round C4j: the raw self-describing `QueryValue` data terminal
  // (`Value<String>`, shamir-types/src/types/value.rs serialize lines 60-95
  // and the deserialize_any visitor lines 165-318; exact golden slots in
  // `converted/roots_side/write_ops/set_op_tests.rs` SET_PLAIN lines 17-19,
  // `inserted_record_tests.rs` lines 28/45/54 and
  // `converted/roots_side/execute_oracle_tests.rs` line 511) and the
  // hand-written `InsertedRecord` data terminal
  // (`src/ops/write/inserted_record.rs`; its bytes are the SAME in both
  // modes, pinned by `inserted_record_tests.rs` lines 22-59). The adapter
  // modules live in `adapters/impl/c4j/`.
  'InsertedRecord',
  'QueryValue',
  // Round C4k: `FieldRuleDto`/`QueryRecord` seeded in `../c4k-seeds.js` (field_rule_tests.rs 94-199/290-446; query_record_tests.rs literals).
  // Round C4l: the five adapter-owned types are seeded in `../c4l-seeds.js` (`C4L_ADAPTER_ORACLE_SEEDS`;
  // `batch_response_tests.rs`, `schema_migration_*_tests.rs` literals) — they join the EXTENDED
  // adapter-owned set of `../generate-nested.ts` (`isAdapterOwnedBase`), never this C4k list.
]);

/**
 * Round C4c-2 closure gate: admitting an adapter-owned base type as a struct
 * member is a WIDENED fact of the round, so a struct whose eligibility rides
 * it joins ONLY through this closed oracle-seed list — the same rule as
 * `STRUCT_ORACLE_SEEDS` for the C4c-1 widening. Round C4f item 4 seeds the
 * FIRST entry, `StatusRepository` (`wire/db_message.rs`, members `db`,
 * `repo`, `effective: DurabilityOverride`, `stored: Option<DurabilityOverride>`,
 * `wal: StatusWal`): its exact numeric bytes are the PINNED composition of
 * (a) the indexed member-map grammar, (b) the `DurabilityOverride` adapter
 * goldens (`repo_ops_tests.rs` `ALTER_WITH_DEFAULT_DURABILITY` line 70 pins
 * `DurabilityOverride::default()` = the empty map `80`; `CREATE_FULL` line
 * 51 pins the same at member id 5), (c) the already-slice `StatusWal` (the
 * shared JSON vector `status-wal-canonical`, numeric_vectors.json) and
 * (d) the root-oracle sample `DbResponse::Status { status: operator_status() }
 * (`converted/roots_side/response_tests.rs` lines 72-107, 353-358), whose
 * numeric bytes oracle #2/#3/#4 checks against the REAL encoder and whose
 * nested `StatusRepository` value is EXACTLY the frame below (the sample is
 * fixed: one repository, `stored: None`, `DurabilityOverride::default()`).
 * The hand-derived frames join the Rust vector test in round item 5, which
 * re-encodes them with the REAL `wire_encode` (the vector dispatch and the
 * shared JSON fixture are item 5's edits, not item 4's). The unseeded
 * adapter-riding parents (`Cond`, `FilterExpr`) stay OUT of this list.
 *
 * Round C4hi seeds SIX adapter-riding plain structs (the same fail-closed
 * rule; each pinned by its own converted exact-byte oracle, see the list):
 * `DeleteOp`, `CallOp`, `SubscriptionSource`, `GroupBy`, `CreateRepoOp` and
 * `AlterRepoOp`. `ByteBuf` joins `ADAPTER_ORACLE_SEEDS` itself.
 */
export const ADAPTER_MEMBER_STRUCT_SEEDS: ReadonlySet<string> = new Set([
  'StatusRepository',
  // Round C4hi — see the STRUCT_ORACLE_SEEDS doc below for the pinning
  // oracle of each seeded adapter-riding struct.
  'DeleteOp',
  'CallOp',
  // `SubscriptionSource` moved to the C4m ADAPTER family (round C4m): its
  // hand-written serde (source.rs 74-120) writes {0, 2, 4} and holes the
  // None filter, so it is adapter-owned, not a plain slice struct.
  'GroupBy',
  'CreateRepoOp',
  'AlterRepoOp',
  // Round C4j: the operand-bearing write ops, each pinned by its converted
  // exact-byte oracle — `SetOp`/`UpdateOp` by
  // `converted/roots_side/write_ops/` (set_op_tests.rs SET_PLAIN lines
  // 17-19; update_op_tests.rs UPDATE_MIN/UPDATE_SET_PLAIN/
  // UPDATE_WHERE_DOLLAR/UPDATE_SELECT/UPDATE_DEFAULTS/UPDATE_UNCHANGED
  // lines 15-82), `InsertOp` by the `execute_oracle_tests.rs`
  // ENTRY_I_NUMERIC values slot (lines 330-333, asserted inside frame A).
  'SetOp',
  'UpdateOp',
  'InsertOp',
  // Round C4j2: the two structs riding the adapter-owned `QueryValue`/`FilterValue` members:
  // `ConstraintsDto` (one_of/default; constraints_dto_wire_tests.rs 92-347) and
  // `CreateIndexOp` (functional_args; create_index_op_tests.rs 92-302).
  'ConstraintsDto', 'CreateIndexOp',
  // Round C4k remainder (task #2030, prompt 350): the five read/DDL structs riding
  // adapter-owned members, each pinned by its own converted exact-byte oracle —
  // `ReadQuery` (TableRef; read_query_tests.rs 21-432: smallest/nested/full NUMERIC +
  // NAMED), `QueryResult` (TransactionInfo/QueryRecord/QueryValue; query_result_tests.rs
  // 44-279: empty/rows/full NUMERIC + NAMED), `AddSchemaRuleOp`/`CreateTableOp`/
  // `SetTableSchemaOp` (FieldRuleDto; ddl_ops_side/*_op_tests.rs exact literals).
  'ReadQuery', 'QueryResult', 'AddSchemaRuleOp', 'CreateTableOp', 'SetTableSchemaOp', 'ReactiveError',
]);

/**
 * The CLOSED seed list of the root payload variants that may carry an
 * adapter-owned member (`generate-ids.ts` reads it): a root variant whose
 * eligibility rides an adapter-owned member joins ONLY through this list,
 * the same fail-closed rule as `ADAPTER_MEMBER_STRUCT_SEEDS`. Round C4c-2
 * item 2 seeds `get_record`; item 4 adds `tx_committed` (the oracle sample
 * `DbResponse::TxCommitted { transaction: TransactionInfo::committed(1, 41,
 * 42, true) }`, response_tests.rs lines 283-289).
 */
export const ROOT_ADAPTER_PAYLOAD_SEEDS: ReadonlySet<string> = new Set(['get_record', 'tx_committed', 'record', 'batch', 'tx_batch', 'execute', 'tx_execute']); // round C4k remainder: +`record` (the `DbResponse::Record` root is now pinned byte for byte by the exact literals of `converted/roots_side/cursor_roots_tests.rs` `record_root_has_exact_numeric_and_named_bytes`: NUMERIC `81 1b 81 00 07` / NAMED, and `create_cursor`/`cursor_page` close WITHOUT a seed — their payloads are slice STRUCTS, not adapter-owned members); round C4l: +`batch`/+`tx_batch` (the `DbResponse::Batch`/`TxBatch` payloads ride the adapter-owned `BatchResponse`; `batch_response_tests.rs` BATCH_RESPONSE_NUMERIC/NAMED and `execute_oracle_tests.rs` pin the bytes); round C4m: +`execute`/+`tx_execute` (the two request roots' payloads ride the adapter-owned `BatchRequest`; `execute_oracle_tests.rs` FRAME A/B/C and `request_tests.rs` 620-748 pin the bytes)

/**
 * Round C4c-2: the CLOSED adapter module-name mapping, one entry per
 * `ADAPTER_ORACLE_SEEDS` entry (kebab-case of the Rust type name, the
 * module file the per-type adapters of later rounds must use:
 * `TableRef` → `table-ref`, `TransactionInfo` → `transaction-info`,
 * `DurabilityOverride` → `durability-override`,
 * `RecordId` → `record-id`).
 */
export const ADAPTER_MODULE_NAMES: Readonly<Record<string, string>> = {
  DurabilityOverride: 'durability-override',
  TableRef: 'table-ref',
  TransactionInfo: 'transaction-info',
  RecordId: 'record-id',
  // Round C4e: the Filter component adapters (kebab-case module files under
  // `wire-dict/adapters/impl/c4e/`).
  Filter: 'filter',
  FilterValue: 'filter-value',
  // Round C4d: kebab-case of the Rust type name; one round file
  // `adapters/impl/c4d/requests.ts` owns all three adapters.
  ListActivityReq: 'list-activity-req',
  ListShapeStatsReq: 'list-shape-stats-req',
  ResetShapeStatsReq: 'reset-shape-stats-req',
  // Round C4hi: the raw-bin `ByteBuf` adapter (module file
  // `adapters/impl/c4hi/byte-buf.ts`).
  ByteBuf: 'byte-buf',
  // Round C4j: the two data-terminal adapters (module files under
  // `adapters/impl/c4j/`).
  InsertedRecord: 'inserted-record',
  QueryValue: 'query-value', // round C4k: `FieldRuleDto` is added in `../c4k-seeds.js` (the `impl/c4k/` subfolder).
};

/**
 * The closed list of the slice types round C4c-1 ADDS (the oracle-seeded
 * enums plus the plain `BatchLimits` struct): a struct that closes over one
 * of these needs its own converted exact-byte oracle (see
 * `STRUCT_ORACLE_SEEDS`).
 */
export const C4C1_SLICE_ADDITIONS: ReadonlySet<string> = new Set([
  'ActivityRow',
  'ResourceRef',
  'SelectExprValue',
  'AggregateField',
  'NumDto',
  'BatchLimits',
  'BufferConfigDto',
  'SetBufferConfigOp',
]);

/**
 * Round C4gh closure gate additions: the externally tagged enums the round
 * seeds by oracle (`EXT_ENUM_ORACLE_SEEDS`). A plain struct that closes over
 * one of these (or over the `FieldPath` alias, itself a C4gh widened fact)
 * must carry its own converted exact-byte oracle seed in
 * `STRUCT_ORACLE_SEEDS` below instead of silently riding the closure.
 */
export const C4GH_SLICE_ADDITIONS: ReadonlySet<string> = new Set([
  'At',
  'OrderByItem',
  'DdlOpKind',
  'DdlOpState',
  'PurgeScope',
  'SubAction',
  'OrderBy',
  'ChgrpOp',
  'ChmodOp',
  'ChownOp',
  'PurgeHistoryOp',
  'AlterSubscriptionOp',
]);

/**
 * The CLOSED list of plain structs whose eligibility depends on a round
 * C4c-1 widened fact (see the module doc) AND whose exact numeric bytes a
 * converted oracle pins with golden literals:
 * - `BufferConfigDto`:
 *   `converted/ddl_side/repo_repl_source_tests/buffer_config_tests.rs`
 *   `DTO_MINIMAL` (line 35: `84 00 00 01 00 03 00 04 00`) and `DTO_FULL`
 *   (lines 40-45), shared JSON vector `buffer-config-dto-minimal`;
 * - `SetBufferConfigOp`: `buffer_ops_tests.rs` `SET_MINIMAL` (lines 30-34:
 *   `83 00 a1 74 01 a4 "main" 02 <DTO>`) and `SET_TTL` (lines 40-43),
 *   shared JSON vector `set-buffer-config-op-minimal`.
 * - `BatchLimits`: `converted/roots_side/execute_oracle_tests.rs`
 *   `LIMITS_NUMERIC` (lines 200-220: ten `usize`/`u64` members, 41 bytes),
 *   shared JSON vector `batch-limits-default`.
 * Round C4gh additions (each pinned by its own converted oracle):
 * - `OrderByItem`: `converted/read_side/clause/order_by_tests.rs`
 *   `ITEM_FULL` (line 19), `ITEM_DEFAULT` (line 23), `ITEM_ABSENT` (line 26)
 *   and the hole/canonical pair (lines 30-34);
 * - `OrderBy`: `converted/read_side/clause/order_by_clause_tests.rs`
 *   `ORDER_EMPTY` (line 24) and `ORDER_TWO_ITEMS` (lines 28-31);
 * - `ChgrpOp`/`ChmodOp`/`ChownOp`:
 *   `converted/batch_side/small_ops/access_ops_tests/chmod_chown_tests.rs`
 *   lines 18-31 (u16 boundaries) and 42-91 (skip holes);
 * - `PurgeHistoryOp`: `converted/batch_side/small_ops/purge_tests.rs`
 *   (nested frames from line 127 on);
 * - `AlterSubscriptionOp`:
 *   `converted/ddl_side/repo_repl_source_tests/subscription_tests.rs`
 *   `ALTER_SUB_PAUSE`/`ALTER_SUB_RESUME`/`ALTER_SUB_SET_PROFILE` (lines
 *   52-57, asserted 146-181).
 * A widened-eligibility struct NOT in this list fails closed and stays out
 * (`ActivityPage` — no converted oracle pins its exact bytes, plan §1.3; it
 * appears only as a roundtrip sample in
 * `converted/roots_side/response_tests.rs:236-240`).
 */
export const STRUCT_ORACLE_SEEDS: ReadonlySet<string> = new Set([
  'InsertOp', // strict_numeric_keys, tombstone 1; execute_oracle_tests.rs ENTRY_I_NUMERIC.
  'ReplicatedEvent', 'ReplicatedRecordChange', // Replicated Pull DTOs: numeric event vectors in the shared Rust oracle.
  'BufferConfigDto',
  'SetBufferConfigOp',
  'BatchLimits',
  // Round C4gh (see the doc above for the pinning oracles).
  'OrderBy',
  'OrderByItem',
  'ChgrpOp',
  'ChmodOp',
  'ChownOp',
  'PurgeHistoryOp',
  'AlterSubscriptionOp',
  // Round grammar (task #2114): structs whose closure rides one of the two
  // new member forms; each pinned by its own converted exact-byte oracle.
  // - `AlterBufferConfigOp` closes over the double-option `BufferConfigPatch`:
  //   `converted/ddl_side/repo_repl_source_tests/buffer_ops_tests.rs`
  //   `ALTER_MINIMAL` (lines 48-53, asserted 89-93) and `ALTER_TTL_NULL`
  //   (lines 57-62, asserted 102-106);
  // - `BufferConfigPatch` itself rides the double-option member (also a
  //   widened fact): `buffer_config_tests.rs` `PATCH_EMPTY` 184,
  //   `PATCH_TTL_NULL` 187, `PATCH_TTL_127` 190, `PATCH_FULL` 193-201;
  // - `InternerDelta` carries the `Vec<(u64, String)>` tuple-pair member:
  //   `converted/batch_side/small_ops/interner_delta_tests.rs` `ONE_ENTRY`
  //   (line 9, asserted 17-18), the empty-entries frame (line 34) and the
  //   epoch boundary grid (lines 43-74).
  'BufferConfigPatch',
  'AlterBufferConfigOp',
  'InternerDelta',
  // Round C4d: `SchemaMigrationPredecessor` — its membership rides the C4d
  // fixed-length byte-array widening (`[u8; 32]`), so the fail-closed gate
  // demands its own converted exact-byte oracle:
  // `converted/admin_side/schema_migration_admin_op_tests.rs`
  // `PLAN_NUMERIC` (lines 191-199: predecessor map `82 01 00 02 dc 00 20`
  // + 32 zero bytes at member id 2 of the plan request frame) and
  // `NAMED_APPLY` (lines 133-135: the named `checksum` array16 form).
  // Round C4f: `DdlOpStatus` closes over the C4gh slice additions
  // `DdlOpKind`/`DdlOpState` (a widened fact of that round), so it needs this
  // general oracle seed ON TOP of the round C4f base58-member seed: the
  // converted strictness oracle `wire/tests/value_types/record_id_string_tests.rs`
  // `rv_query_types_a984dfed_ddl_op_status_envelope_is_base58_str` (the
  // field-by-field `fixmap` builder asserted equal against the REAL encoder,
  // lines 76-104) pins its member set and every member value.
  'SchemaMigrationPredecessor',
  'DdlOpStatus',
  // Round C4f item 2: `ActivityPage` (`rows: Vec<ActivityRow>`,
  // `continuation: Option<String>` skipped when none — activity_page.rs
  // lines 7-16, every serde fact pinned) rides the C4c-1 addition
  // `ActivityRow`, so it needs this general oracle seed ON TOP of the
  // closed form gates: its bytes are the PINNED composition (the indexed
  // struct member-map grammar, the `Vec` fixarray/array form, the
  // `skip_serializing_if` omission and the exact `ActivityRow` numeric
  // goldens `admin_side/activity_row_tests.rs` lines 103-110 / 136-141)
  // applied to the root-oracle sample `DbResponse::ActivityPage { page:
  // ActivityPage::new(Vec::new(), None) }`
  // (`converted/roots_side/response_tests.rs` lines 236-241, variant id 11,
  // whose numeric bytes oracle #2/#3/#4 checks against the REAL encoder);
  // the hand-derived frames join the Rust vector test in round item 5,
  // which re-encodes them with the REAL `wire_encode`.
  'ActivityPage',
  // Round C4f item 4: `OperatorStatus` (`wire/db_message.rs`, members
  // `server_version`, `format_epoch`, `stamp_outcome`, `uptime_ms`, `role`,
  // `node_id`, `replication`, `repositories`) rides the C4f slice addition
  // `StatusRepository` (a widened fact of this round — see
  // `C4F_SLICE_ADDITIONS` below), so it needs this general oracle seed ON
  // TOP of the addition gate: its bytes are the PINNED composition (the
  // indexed member-map grammar, the bare unit-variant ids of the
  // already-slice `StatusStampOutcome`/`StatusRole`, the `Vec` fixarray
  // form, `Some("node-a")` as the string value) applied to the SAME fixed
  // root-oracle sample `DbResponse::Status { status: operator_status() }`
  // (`converted/roots_side/response_tests.rs` lines 72-107, 353-358; the
  // root `status` variant id 26, whose numeric bytes oracle #2/#3/#4 checks
  // against the REAL encoder); the hand-derived frame joins the Rust vector
  // test in round item 5.
  'OperatorStatus',
  // Round C4hi: the six adapter-riding plain structs (all also seeded in
  // `ADAPTER_MEMBER_STRUCT_SEEDS`), each pinned by its own converted
  // exact-byte oracle:
  // - `DeleteOp`: `converted/batch_side/small_ops/delete_call_ops_tests/
  //   delete_op_tests.rs` `DELETE_FULL` (lines 21-24), the skipped-member
  //   grid (lines 106-201: both-skipped, hand frames with defaults, the
  //   empty-`select` map) and the reject classes (lines 205-244);
  // - `CallOp`: `delete_call_ops_tests/call_op_tests.rs` `CALL_FULL`
  //   (lines 12-14), the skip/default holes (lines 34-57) and the rejects
  //   (lines 61-85);
  // - `SubscriptionSource` moved to the C4m ADAPTER family (the same
  //   subscription_tests.rs oracles pin its adapter module).
  // - `GroupBy`: `converted/read_side/clause/group_by_tests.rs`
  //   `GROUP_EMPTY`/`GROUP_TEAM`/`GROUP_TEAM_HAVING_EQ` (lines 16-29,
  //   asserted 42-78) and the rejects (lines 89-96) — the oracle that pins
  //   the `Vec<FieldPath>` member form (a msgpack array of string arrays,
  //   the `FieldPath = Vec<String>` alias of `read/core/field_path.rs:2`).
  // - `CreateRepoOp`/`AlterRepoOp`:
  //   `converted/ddl_side/repo_repl_source_tests/repo_ops_tests.rs`
  //   (`CREATE_MINIMAL` line 36 through `CREATE_DURABILITY_FULL` lines
  //   59-67, `ALTER_WITH_DEFAULT_DURABILITY` line 70,
  //   `ALTER_DURABILITY_U64_MAX` lines 75-81, asserted 94-185; rejects
  //   lines 230-301).
  'DeleteOp',
  'CallOp',
  'GroupBy',
  'CreateRepoOp',
  'AlterRepoOp',
  // Round C4j: the plain struct that closes over the round C4f base58
  // addition `SchemaMigrationTarget` — its exact bytes are the
  // `STATUS_NUMERIC` payload (bytes 2.., `schema_migration_admin_op_tests.rs`
  // lines 158-163, asserted 184-190) with the deny_unknown_fields reject
  // literals at lines 279-296.
  'SchemaMigrationStatusRequest',
  // Round C4j2: both structs above ALSO ride widened member facts (`ConstraintsDto` closes
  // over `NumDto`; `CreateIndexOp` carries `Vec<Vec<String>>`, MINIMAL_NUMERIC 92-103 /
  // FULL_NUMERIC 139-162) — each needs this seed on top of its adapter seed.
  'ConstraintsDto',
  'CreateIndexOp',
  // Round C4k: `Select` rides the C4j2 addition `SelectItem`; bytes = the `Select::all()` sub-frame of the ReadQuery golden (read_query_tests.rs 10-15 + FULL); SLICE_DEPTH_BUDGET 4 -> 5.
  'Select',
  // Round C4k remainder: the two structs riding the round's own C4j2/C4gh additions —
  // `ReadQuery` closes over `Select`/`Pagination` (C4j2) AND the newly seeded `Temporal`
  // ext enum (read_query_tests.rs 21-432: smallest 15 B, nested 58 B, full 162 B NUMERIC
  // + the exact 432 B NAMED frame); `QueryResult` closes over `DdlOpState` (C4gh) plus
  // the `Option<Vec<u64>>` versions form (query_result_tests.rs 44-279: empty 3 B,
  // rows 6 B, full 128 B NUMERIC + 478 B NAMED).
  'ReadQuery',
  'QueryResult',
  'BatchResponse',
  'SchemaMigrationSubmission',
  'SchemaMigrationMetadata',
  'SchemaMigrationFunctionDependencies',
  'SchemaMigrationOp',
  // Round C4l: `ReplRepoInfo` rides the exact `Option<[u8; 16]>` lineage-id member
  // (`repl_response_tests.rs` Hello goldens pin the byte-array form).
  'ReplRepoInfo', 'ReplTableInfo', 'InsertConflict', // Round numeric-fktsgen: InsertConflict.target is the Vec<IdPath> widening (insert_conflict.rs).
]);

/**
 * Round C4hi MEMBER-LEVEL closure gate: the CLOSED list of exact
 * `${typeName}.${field.wire}` owner/member pairs whose membership rides the
 * new `Vec<FieldPath>` widening (the member TYPE is exactly `Vec<FieldPath>`;
 * `FieldPath = Vec<String>` per `read/core/field_path.rs:2`). A type-wide
 * `STRUCT_ORACLE_SEEDS` entry alone is insufficient: a struct that uses the
 * exact `Vec<FieldPath>` form joins ONLY when its exact pair is seeded HERE,
 * IN ADDITION to `STRUCT_ORACLE_SEEDS` and the `ADAPTER_MEMBER_STRUCT_SEEDS`
 * adapter-member gate — all three stay independent gates. The Rust oracle
 * pins the representation at `GroupBy.fields`
 * (`converted/read_side/clause/group_by_tests.rs` `GROUP_EMPTY` line 17,
 * `GROUP_TEAM` line 21, `GROUP_TEAM_HAVING_EQ` lines 26-29 and the rejects
 * lines 94-96: a msgpack array of string arrays).
 */
export const VEC_FIELD_PATH_MEMBER_SEEDS: ReadonlySet<string> = new Set([
  'GroupBy.fields',
]);

// Round C4j2 MEMBER-LEVEL closure gate: the CLOSED `${typeName}.${field.wire}` pairs whose
// membership rides the exact `Vec<Vec<String>>` widening, the same rule as `VEC_FIELD_PATH_MEMBER_SEEDS`;
// riders: `CreateIndexOp.fields`/`.include` (create_index_op_tests.rs MINIMAL 92-103, FULL 139-162).
export const VEC_VEC_STRING_MEMBER_SEEDS: ReadonlySet<string> = new Set(['CreateIndexOp.fields', 'CreateIndexOp.include']);

// Round C4j2: the CLOSED decode-only `deserialize_with` validators whose NUMERIC bytes are
// pinned and whose decode rule adds no byte form: `deserialize_aggregate_input` on
// `Option<FilterValue>` (select_item_tests.rs 7-12 and 594-617) and `deserialize_fts_tokenizer`/
// `deserialize_vector_metric`/`deserialize_vector_quantization` on `Option<String>`
// (create_index_op_tests.rs 204-282: Rust-decode-only validators, no byte rule).
export const PINNED_DESERIALIZE_WITH: Readonly<Record<string, string>> = {
  deserialize_aggregate_input: 'Option<FilterValue>', deserialize_fts_tokenizer: 'Option<String>',
  deserialize_vector_metric: 'Option<String>', deserialize_vector_quantization: 'Option<String>', nil_preserving_query_result_value: 'Option<QueryResultValue>',
};

// Round C4j2: the path-qualified `is_false` skip alias (ConstraintsDto auto_now/auto_now_add,
// constraints_dto_wire_tests.rs 61-64 + DEFAULT line 100; rule = bare `is_false`). Round C4k
// remainder: the three read-chain predicates pinned by the ReadQuery/QueryResult goldens
// (`read_query_tests.rs` 21-208, `query_result.rs` 131-207: `Pagination::is_none` skip
// `Pagination::None`, `Temporal::is_latest` skip the `#[default] Latest` unit variant,
// `std::ops::Not::not` skip a `false` bool — all three behave exactly like bare `is_false`).
export const QUALIFIED_SKIP_VALUES: ReadonlySet<string> = new Set([
  'crate::admin::types::schema_ops::is_false',
  'Pagination::is_none',
  'Temporal::is_latest',
  'std::ops::Not::not',
]);

/**
 * Round C4f (task #2115) item 4 slice additions: the seed-gated type the
 * adapter-membership widening admits (`StatusRepository`, see
 * `ADAPTER_MEMBER_STRUCT_SEEDS`) plus, since the audit fix, the round C4f
 * base58-member addition `SchemaMigrationTarget` (admitted through its direct
 * `BASE58_MEMBER_STRUCT_SEEDS` gate): a struct whose closure rides EITHER
 * entry needs its own `STRUCT_ORACLE_SEEDS` entry (the same rule as
 * `C4C1_SLICE_ADDITIONS`/`C4GH_SLICE_ADDITIONS`; `OperatorStatus` carries it
 * above). The snapshot `SchemaMigrationStatusRequest` (`target:
 * SchemaMigrationTarget` + a terminal `u16`) rides the base58 closure and
 * round C4j (task #2137) seeded it in `STRUCT_ORACLE_SEEDS`: its exact
 * standalone bytes are now explicitly pinned — the `STATUS_NUMERIC` payload
 * (bytes 2.. of `schema_migration_admin_op_tests.rs` lines 158-163,
 * asserted 184-190) with the direct deny_unknown_fields reject frames
 * (payload bytes 2.. of lines 279-287). Its sibling riders
 * `SchemaMigrationApplyRequest`/`SchemaMigrationPlanRequest`/
 * `SchemaMigrationStatusResult` still fail closed through the same gate.
 */
export const C4F_SLICE_ADDITIONS: ReadonlySet<string> = new Set([
  'StatusRepository',
  'SchemaMigrationTarget',
]);

/**
 * Round grammar (task #2114) closure gate: admitting the DOUBLE-OPTION
 * member form (`Option<Option<u64>>` with
 * `deserialize_with = deserialize_double_option`; three wire states — the
 * omitted member is the outer `None`, `nil` is `Some(None)`, the integer is
 * `Some(Some(v))`; pinned by
 * `converted/ddl_side/repo_repl_source_tests/buffer_config_tests.rs`
 * `PATCH_EMPTY` line 184, `PATCH_TTL_NULL` line 187, `PATCH_TTL_127` line
 * 190, `PATCH_FULL` lines 193-201, asserted at lines 237-254) is a WIDENED
 * fact, so a struct whose eligibility rides it joins ONLY through this
 * closed seed list. The named-form TS representation: the key ABSENT is the
 * outer `None`, the key `null` is `Some(None)`, the key's number is
 * `Some(Some(v))` — all three states distinguishable.
 */
export const DOUBLE_OPTION_STRUCT_SEEDS: ReadonlySet<string> = new Set([
  'BufferConfigPatch',
]);

/**
 * Round grammar (task #2114) closure gate: admitting the TUPLE-PAIR member
 * form (`Vec<(u64, String)>` — a msgpack array of 2-element arrays, pinned
 * by `converted/batch_side/small_ops/interner_delta_tests.rs` `ONE_ENTRY`
 * line 9 and the empty frame at line 34; derive anchor
 * interner_delta_tests.rs lines 107-110: tuples as arrays via
 * `indexed_keys.rs` serialize_tuple → IndexedSeq) is a WIDENED fact, so a
 * struct whose eligibility rides it joins ONLY through this closed seed
 * list. The named-form TS representation is an array of
 * `[bigint-or-number, string]` pairs with the pinned `u64` representation.
 */
export const TUPLE_PAIR_STRUCT_SEEDS: ReadonlySet<string> = new Set([
  'InternerDelta',
  'ReplicatedEvent', // `field_bindings` uses the same exact Vec<(u64, String)> wire grammar, pinned by wire/replicated/event_tests.rs.
]);

/**
 * Round grammar (task #2114) slice additions: the seed-gated types the two
 * new member forms admit. A further struct whose closure rides one of these
 * needs its own `STRUCT_ORACLE_SEEDS` entry (the same rule as
 * `C4GH_SLICE_ADDITIONS`).
 */
export const GRAMMAR_SLICE_ADDITIONS: ReadonlySet<string> = new Set([
  'BufferConfigPatch',
]);

/**
 * Round C4f (task #2115) closure gate: admitting the BASE58 `RecordId` MEMBER
 * form is a WIDENED fact, so a struct whose eligibility rides it joins ONLY
 * through this closed seed list — the same fail-closed rule as
 * `DOUBLE_OPTION_STRUCT_SEEDS`/`TUPLE_PAIR_STRUCT_SEEDS`. The member form
 * (`scalars/record_id_string.rs`): the wire value is a MessagePack STRING of
 * the canonical base58btc text (`serializer.collect_str`,
 * record_id_string.rs:7-9; the strict visitor rejects ANY bin payload even
 * when its bytes are the ASCII of the canonical token, lines 57-77, and the
 * canonical check `id.to_string() != value` rejects non-canonical text, line
 * 72); the numeric indexed form carries the SAME string (pinned by exact
 * numeric goldens in the oracles below), never the 16-byte bin of the
 * adapter-owned `record_id_wire` form (`adapters/impl/c4c2/record-id.ts`).
 * The exact `with` fact values the closed form admits:
 * `crate::wire::record_id_string` on the exact type `RecordId`,
 * `crate::wire::record_id_string::option` on the exact type
 * `Option<RecordId>` (the option adapter wraps the same strict visitor,
 * record_id_string.rs:15-55), and `id_as_base58_string` on the exact type
 * `RecordId` (`read/core/query_result.rs:89-110`, same collect_str rule).
 * Seeded (each pinned by its own converted exact-byte oracle):
 * - `SchemaMigrationTarget`: `converted/admin_side/
 *   schema_migration_admin_op_tests.rs` `STATUS_NUMERIC` lines 177-185 /
 *   `PLAN_NUMERIC` lines 192-203 / `APPLY_NUMERIC` lines 207-222 (the target
 *   payload map `81 00 b0` + 16 ASCII '1' bytes — member id 0 is the base58
 *   STRING, not a bin) and the unknown-member reject lines 288-296;
 * - `CorruptRecordRef`: `converted/batch_side/small_ops/
 *   corrupt_record_ref_tests.rs` `ZERO_ID` lines 13-16 and `PREFIXED_ID`
 *   lines 29-32 (member id 1 is the base58 string `b0`/`b5` frame; the
 *   bin-at-site reject is lines 84-90, the invalid-base58 reject lines
 *   93-98, and the permissive unknown-member IGNORE is lines 59-70);
 * - `DdlOpStatus` / `DropIndexOp` / `RenameIndexOp`:
 *   `wire/tests/value_types/record_id_string_tests.rs` pins the member
 *   values and the member set of each (named-form `fixmap` builders asserted
 *   byte-equal against the REAL rmp_serde encoder: DdlOpStatus lines 76-104,
 *   DropIndexOp lines 106-123, RenameIndexOp lines 125-141; the strictness
 *   cases lines 143-187: non-canonical base58, bin8 at the site through the
 *   Option adapter — all errors). Their indexed member maps follow the
 *   derive's declaration-index grammar with the snapshot `skip_serializing_if`
 *   omissions (`if_exists: false`, `hmac`/`request_id` None), the same rules
 *   the numeric DropFunctionOp golden pins
 *   (`schema_migration_op_tests.rs` line 329: `81 0a 81 00 a1 f` — map(1),
 *   both skipped members absent); the shared JSON vectors of item 5 are the
 *   hand-derived frames the Rust vector test re-checks against the REAL
 *   encoder.
 * A struct riding the base58 member and NOT in this list fails closed and
 * stays out.
 */
export const BASE58_MEMBER_STRUCT_SEEDS: ReadonlySet<string> = new Set([
  'SchemaMigrationTarget',
  'DdlOpStatus',
  'DropIndexOp',
  'RenameIndexOp',
  'CorruptRecordRef',
  // Round C4k remainder: the `QueryResult.op_id` option base58 member
  // (`query_result.rs` 196-203, `record_id_string::option`; the corrupt
  // `id` member rides `CorruptRecordRef` above, not the parent). Pinned by
  // the FULL goldens (`query_result_tests.rs`: op_id = `b0` + 16 '1').
  'QueryResult',
]);

/**
 * Audit hardening of the base58 member rule: the exact parent + FIELD WIRE +
 * exact `with` fact + exact member type allowlist behind
 * `BASE58_MEMBER_STRUCT_SEEDS`. A seeded parent whose base58 rider does not
 * match its entry EXACTLY — an additional base58 member, a renamed or wrong
 * base58 field, a different member wire, a duplicated `with` fact, or an
 * unsupported extra `with` fact on the same field — fails closed during
 * selection (`generate-nested.ts` `base58FieldSeedsMatch` and the two
 * independent mirrors). Every entry's fact/type pair must agree with
 * `BASE58_WITH_FACTS` (proved by `base58SeedSetsAgree` below and by the
 * round controls).
 */
export interface Base58MemberSeed {
  readonly fact: string;
  readonly type: string;
}

export const OPTIONAL_BIN_MEMBER_SEEDS: Readonly<Record<string, { readonly type: string; readonly fact: string }>> = { 'ReplicatedRecordChange.value': { type: 'Option<Vec<u8>>', fact: 'optional_bin' } }; // exact optional-bin field allowlist; this does not admit other Option<Vec<u8>> fields

export const BASE58_MEMBER_FIELD_SEEDS: Readonly<Record<string, Readonly<Record<string, Base58MemberSeed>>>> = {
  SchemaMigrationTarget: {
    database_identity: { fact: 'crate::wire::record_id_string', type: 'RecordId' },
  },
  DdlOpStatus: {
    op_id: { fact: 'crate::wire::record_id_string', type: 'RecordId' },
  },
  DropIndexOp: {
    request_id: { fact: 'crate::wire::record_id_string::option', type: 'Option<RecordId>' },
  },
  RenameIndexOp: {
    request_id: { fact: 'crate::wire::record_id_string::option', type: 'Option<RecordId>' },
  },
  CorruptRecordRef: {
    id: { fact: 'id_as_base58_string', type: 'RecordId' },
  },
  QueryResult: {
    op_id: { fact: 'crate::wire::record_id_string::option', type: 'Option<RecordId>' },
  },
};

/**
 * The exact BASE58 `RecordId` member forms the closed rule covers (moved
 * here from `generate-nested.ts` so the seed map below can be checked
 * against it): the `with` adapters `crate::wire::record_id_string` /
 * `id_as_base58_string` on the exact type `RecordId`, and
 * `crate::wire::record_id_string::option` on the exact type
 * `Option<RecordId>`. Every other type/fact combination fails closed.
 */
export const BASE58_WITH_FACTS: Readonly<Record<string, string>> = {
  'crate::wire::record_id_string': 'RecordId',
  id_as_base58_string: 'RecordId',
  'crate::wire::record_id_string::option': 'Option<RecordId>',
  // Round C4j2: the `Pagination::After` after_id option base58 `with` fact (the twin's
  // `opt_record_id_base58`, pagination_tests.rs 25-63: a STRING of the canonical base58
  // text, None skipped), pinned by the After goldens.
  opt_record_id_base58: 'Option<RecordId>',
};

/**
 * Proof that the five-name seed set and the exact field map agree: the same
 * parent names, and every entry's fact/type pair is a closed
 * `BASE58_WITH_FACTS` form. Read by the round controls; `true` on this tree.
 */
export function base58SeedSetsAgree(): boolean {
  const names = Object.keys(BASE58_MEMBER_FIELD_SEEDS).sort();
  const seeded = [...BASE58_MEMBER_STRUCT_SEEDS].sort();
  if (names.length !== seeded.length) return false;
  if (names.some((name, index) => name !== seeded[index])) return false;
  for (const fields of Object.values(BASE58_MEMBER_FIELD_SEEDS)) {
    for (const seed of Object.values(fields)) {
      if (BASE58_WITH_FACTS[seed.fact] !== seed.type) return false;
    }
  }
  return true;
}

/**
 * Round grammar (task #2114) fail-closed enum gate: an EXTERNALLY TAGGED enum
 * variant member carrying one of the widened member forms (the pinned
 * double-option `Option<Option<u64>>` +
 * `deserialize_with = deserialize_double_option`, the tuple-pair
 * `Vec<(u64, String)>`, the round C4f base58 `RecordId` form, or the round
 * C4f recursive `Box<SelectExpr>` member) is a WIDENED fact — `memberTag`
 * admits it for structs through the seeded struct gates above, so an enum
 * variant riding it must be pinned by its OWN closed enum+variant seed here.
 * Keys are the exact `Enum::variant` pairs (`${enumName}::${variantWire}`).
 * The ONLY rider today is the recursive `Box<SelectExpr>` member of the
 * `SelectExpr` Add/Sub/Mul/Div struct variants (round C4f item 3; pinned by
 * the converted oracle `converted/read_side/tagged/select_expr_tests.rs`
 * lines 49-113), so the set carries exactly those four `SelectExpr::*` keys:
 * a mutated enum whose variant carries `Box<SelectExpr>` (e.g. `GroupRef`)
 * has NO seed key here and fails closed. No snapshot variant rides the
 * double-option, tuple-pair or base58 forms, and none of those gains a key.
 */
export const EXT_ENUM_VARIANT_FORM_SEEDS: ReadonlySet<string> = new Set([
  'SelectExpr::add',
  'SelectExpr::sub',
  'SelectExpr::mul',
  'SelectExpr::div',
  // Round C4j2: `Pagination::After` rides the closed base58 `opt_record_id_base58` form
  // (see `BASE58_WITH_FACTS`; pagination_tests.rs After goldens).
  'Pagination::After',
]);

/**
 * Audit hardening of the recursive widening (round C4f item 3): the EXACT
 * enum + variant + field wire + member type set behind the four
 * `EXT_ENUM_VARIANT_FORM_SEEDS` keys (the keys must agree with the four
 * names — proved by the round controls). `generate-nested.ts`
 * `extEnumAdmissible` admits a `Box<SelectExpr>` variant member ONLY on the
 * seeded variant's pinned field wire with the EXACT raw type
 * `Box<SelectExpr>`, and a seeded variant carries ONLY those pinned members:
 * `Option<Box<SelectExpr>>`, `Box<GroupRef>`, any other `Box`, a renamed
 * field, an extra member or a non-Box widened member on a seeded variant
 * fails closed (also mirrored independently in both fixed-point mirrors).
 */
export const EXT_ENUM_BOX_MEMBER_SEEDS: Readonly<Record<string, Readonly<Record<string, string>>>> = {
  'SelectExpr::add': { left: 'Box<SelectExpr>', right: 'Box<SelectExpr>' },
  'SelectExpr::sub': { left: 'Box<SelectExpr>', right: 'Box<SelectExpr>' },
  'SelectExpr::mul': { left: 'Box<SelectExpr>', right: 'Box<SelectExpr>' },
  'SelectExpr::div': { left: 'Box<SelectExpr>', right: 'Box<SelectExpr>' },
};

/** Pinned Rust `#[default]` unit-enum variants (see the module doc). */
export const ENUM_DEFAULTS: Readonly<Record<string, string>> = {
  FkAction: "'no_action'",
  UpdateReturnMode: "'changed'",
  ReplDirection: "'pull'",
  ReplMode: "'read_only'",
  // Round C4gh: `#[default] asc` of `OrderDirection`, pinned byte for byte
  // by the `OrderByItem` goldens (`order_by_tests.rs` `ITEM_DEFAULT` line 23
  // and `ITEM_ABSENT` lines 26, 75-86: the omitted direction decodes to
  // index 0 and re-encodes at key 1 as `0x01 0x00`).
  OrderDirection: "'asc'",
  // Round C4hi: `#[default] All` of `EventMask` (the bare unit index 0),
  // pinned byte for byte by the `SubscriptionSource` decode hole
  // (`converted/ddl_side/repo_repl_source_tests/subscription_tests.rs`
  // lines 103-107: the id-2-less frame decodes `events = EventMask::All`
  // and re-encodes as SOURCE_MINIMAL with id 2 = `00`).
  EventMask: "'all'",
  // Round C4k remainder: the `#[default]` variants riding the ReadQuery skip
  // predicates (`Pagination::None` unit variant, `Temporal::Latest` unit
  // variant; temporal.rs 26-31 and limit.rs), pinned by the smallest
  // ReadQuery golden (`read_query_tests.rs` SMALLEST_NUMERIC: both members
  // ABSENT from the 15-byte frame).
  Pagination: "'None'",
  Temporal: "'latest'",
};

/**
 * The CLOSED seed list of externally tagged enums of the slice: every entry
 * must be a derived enum with unit/newtype/struct variants only whose numeric
 * bytes a
 * Rust oracle under `wire/codec/tests/derive/converted/` pins with exact
 * golden literals. Enum `tag`/`content`/`untagged` metadata describes the
 * NAMED form and does not by itself exclude. Candidates that stay OUT:
 * C4l adds converted numeric oracles for ReplResponse's Hello publication
 * scopes, Pull and Error payloads, replacing the previous roundtrip-only gap.
 * Round C4l now admits ReplResponse and its proven nested Hello publication
 * shape; ExportPhase/ExportFailure/ChangeOpKind remain outside the converted
 * numeric oracle set.
 * Round C4f item 3 admits `SelectExpr` (its converted oracle pins every accept and reject frame; the recursive `Box<SelectExpr>`
 * member joins as the EXACT member type text, bounded by the generated
 * graph's own `SLICE_DEPTH_BUDGET`); `SelectItem`/`Pagination` stay out
 * C4j2-era (members outside the slice, `deserialize_with`
 * `deserialize_aggregate_input`, `with` `opt_record_id_base58`) but are
 * C4j2/C4k slice additions today (`C4J2_SLICE_ADDITIONS`). Round C4gh: `DdlOpKind`/`DdlOpState`/
 * `PurgeScope` are no longer exclusions — each now has its own converted
 * exact-byte oracle (`ddl_op_kind_tests.rs`, `ddl_op_state_tests.rs`,
 * `purge_tests.rs`; see `EXT_ENUM_ORACLE_SEEDS`). Round C4k remainder:
 * `Temporal` is no longer an exclusion — oracle f1ec38025 pins its numeric
 * bytes via the ReadQuery goldens (`read_query_tests.rs` FULL_NUMERIC
 * `07 81 01 81 00 81 00 09` = `AsOf{at: Version(9)}`; it is seeded in
 * `EXT_ENUM_ORACLE_SEEDS` below).
 */
/**
 * The CLOSED list of externally tagged enums whose Rust type is a PLAIN
 * `#[derive(Serialize, Deserialize)]` enum (round C4gh): plain Serde
 * classifies an unknown UNSIGNED variant identifier as `decode`, unlike the
 * custom generated wire enums which classify it as `invalid-identifier`.
 * Pinned by the oracle rejection tests `at_tests.rs` lines 143-151,
 * `purge_tests.rs` lines 236-247 and `subscription_tests.rs` lines 271-290.
 */
export const PLAIN_SERDE_EXT_ENUMS: ReadonlySet<string> = new Set([
  'At',
  'DdlOpKind',
  'DdlOpState',
  'PurgeScope',
  'SubAction',
]);

/**
 * Round C4gh: the entries the round ADDS to the generated tables. These are
 * emitted in a COMPACT form (each struct entry, and each non-unit variant of
 * an ext enum, on a single line with the member rows inline) to keep the
 * generated module within its 1000-line budget; each member row string is
 * still the exact `memberRowText(...)` text. Pre-C4gh entries keep the
 * original multi-line layout.
 */
export const C4GH_COMPACT_NAMES: ReadonlySet<string> = new Set([
  'At',
  'DdlOpKind',
  'DdlOpState',
  'PurgeScope',
  'SubAction',
  'ChmodOp',
  'ChownOp',
  'ChgrpOp',
  'OrderBy',
  'OrderByItem',
  'PurgeHistoryOp',
  'AlterSubscriptionOp',
  // Round grammar (task #2114): keep the generated module within its
  // 1000-line budget.
  'BufferConfigPatch',
  'AlterBufferConfigOp',
  'InternerDelta',
  // Round C4d: `ReplRequest` joins in the COMPACT emission form (two
  // single-line variant rows) to keep the generated module small; the row
  // text is still the exact `memberRowText` output.
  'ReplRequest',
  // Round C4l: ReplResponse's three variants are also emitted compactly.
  'ReplResponse',
  // Round C4hi: the six seeded structs join in the COMPACT emission form
  // (same reason; each row is still the exact `memberRowText` output).
  'DeleteOp',
  'CallOp',
  'SubscriptionSource',
  'GroupBy',
  'CreateRepoOp',
  'AlterRepoOp',
  // Round C4j2: COMPACT emission (exact `memberRowText`) keeps the module within budget.
  'Pagination', 'SelectItem', 'ConstraintsDto', 'CreateIndexOp',
]);

export const EXT_ENUM_ORACLE_SEEDS: ReadonlySet<string> = new Set([
  'Actor', // Replicated Pull DTO oracle: Actor's external enum IDs are pinned by the System/Admin(42)/User(73) event frames.
  // `converted/read_side/visibility_tests.rs` lines 43-113 pin the exact
  // numeric goldens of both types (`VisibilityState::Visible` = 00,
  // `Pending` = 81 01 83 .. , `VisibilityWait::Strict` = 00,
  // `Bounded` = 81 01 81 00 ..) and lines 115-119 run the shared
  // typed-error contract over both.
  'VisibilityWait',
  'VisibilityState',
  // `converted/read_side/tagged/list_op_tests.rs` pins the exact numeric
  // goldens of all eight `ListOp` variants (lines 44-112: unit variants as
  // the bare id `00`/`01`/`04`/`06`, struct variants as the one-entry map
  // `81 <id> <payload-map>`, with the `default_repo` = "main" default
  // decodable at line 146-150) and lines 161-194 pin the typed-error cases
  // (unknown outer variant `81 63 c0` = invalid-identifier, wrong member
  // type `81 02 81 00 c0` = decode, positional payload array =
  // `StrictIdsError::PositionalStruct`).
  'ListOp',
  // `converted/read_side/untagged/group_ref_tests.rs` pins the exact numeric
  // goldens of both variants (lines 14-87: `Name` = `81 00 81 00 <str>`,
  // `Id` = `81 01 81 00 <u64>`, including the empty-string and `u64::MAX`
  // boundaries) and lines 97-130 pin the typed-error cases (unknown outer
  // variant id `81 02 c0` = invalid-identifier, integer where the `name`
  // string is expected `81 00 81 00 03` = decode, positional payload array =
  // `StrictIdsError::PositionalStruct`). The enum-level `untagged` metadata
  // describes the NAMED form only: the derived NUMERIC form is the same
  // externally tagged grammar.
  'GroupRef',
  // Round C4c-1: the NEWTYPE-VARIANT and mixed-shape enum candidates of the
  // round brief, each with the converted oracle that pins its exact numeric
  // bytes:
  // - `ActivityRow` (`tag = kind`, remote = Self — the NAMED form only):
  //   `converted/admin_side/activity_row_tests.rs` pins the Session golden
  //   (lines 103-110: `81 00 87 00 01 ...`), the Cursor golden (lines
  //   146-149) and the typed-error matrix (lines 210-260); the `usize`
  //   members (`open_transactions`/`open_cursors`) serialize exactly as
  //   `u64`.
  'ActivityRow',
  // - `ResourceRef` (untagged, deny_unknown_fields): six STRUCT variants
  //   pinned by `converted/batch_side/resource_ref_tests.rs` lines 45-99
  //   (one-entry map `{id: {0: payload}}`, the `[String; 2]`/`[String; 3]`
  //   Store/Table payloads as plain string arrays) and the typed-error cases
  //   at lines 103-150 (unknown id `81 06 c0` = invalid-identifier, wrong
  //   payload type = Decode).
  'ResourceRef',
  // - `SelectExprValue` (untagged): unit `Null` = bare `00` and the four
  //   newtype variants as one-entry maps, pinned by
  //   `converted/read_side/untagged/select_expr_value_tests.rs` lines 20-56.
  'SelectExprValue',
  // - `AggregateField` (untagged): newtype `Field(FieldPath)` = `81 00 91 a1 78`
  //   and unit `All` = bare `01`, pinned by
  //   `converted/read_side/untagged/aggregate_field_tests.rs` lines 15-27;
  //   the rejection classes at lines 60-90 (unknown index `81 02 c0` =
  //   InvalidIdentifier, string where the array is expected `81 00 a1 78` =
  //   Decode) pin the reject-vector classes.
  'AggregateField',
  // - `NumDto` (untagged): `Int(i64)` = `81 00 05`, `F64(f64)` =
  //   `81 01 cb 3f f8 ..`, pinned by
  //   `converted/read_side/untagged/num_dto_tests.rs` lines 17-38.
  'NumDto',
  // Round C4gh: the read-chain leaf, access/purge, subscription and DDL
  // enum candidates, each with the converted oracle that pins its exact
  // numeric bytes:
  // - `At` (externally tagged, two NEWTYPE variants `Version(u64)` /
  //   `Timestamp(u64)`): `converted/read_side/clause/at_tests.rs` pins every
  //   u64 boundary of both variants (lines 16-63, asserted 77-133) and the
  //   rejection classes (lines 143-151: string/signed identifier =
  //   invalid-identifier, unknown id / wrong payload = decode).
  'At',
  // - `DdlOpKind` (11 struct variants over strings):
  //   `converted/ddl_side/ddl_op_kind_tests.rs` pins every variant golden
  //   (lines 53-95, asserted 97-226) and the rejection classes (lines
  //   236-249).
  'DdlOpKind',
  // - `DdlOpState` (unit `in_progress`/`unknown`, struct `succeeded` /
  //   `succeeded_via_crash_recovery` / `failed`):
  //   `converted/ddl_side/ddl_op_state_tests.rs` pins the unit ids (lines
  //   67-70), the u64 boundary grids (lines 18-65, asserted 119-171), the
  //   `Failed` golden (line 161) and the rejection classes (lines 190-201).
  'DdlOpState',
  // - `PurgeScope` (two struct variants over one `u64`):
  //   `converted/batch_side/small_ops/purge_tests.rs` pins both variants at
  //   the full u64 boundary grid (lines 40-124).
  'PurgeScope',
  // - `SubAction` (unit `pause`/`resume`, newtype `set_profile(String)`):
  //   `converted/ddl_side/repo_repl_source_tests/subscription_tests.rs`
  //   `SUB_ACTION_PAUSE`/`SUB_ACTION_RESUME`/`SUB_ACTION_SET_PROFILE`
  //   (lines 37-43, asserted 78-90; rejections 263-292).
  'SubAction',
  // Round C4d: `ReplRequest` (derived, named form `remote = Self`,
  // `tag = repl_op` — the NAMED form only). Its numeric bytes are pinned by
  // the converted oracle `converted/admin_side/repl_request_tests.rs`
  // (hello/pull accept frames lines 50-216, the typed-error matrix lines
  // 220-257 and the unknown variant / positional cases lines 260-278); it
  // closes the root variant `repl` of `DbRequest` (a NEWTYPE variant over
  // this enum, admitted at the root ONLY behind `ROOT_ENUM_PAYLOAD_SEEDS`).
  'ReplRequest',
  // Round C4f item 3: `SelectExpr` (derived, named form `tag = "op"`,
  // `rename_all = "snake_case"`, `deny_unknown_fields`, `remote = Self` —
  // the NAMED form only; the NUMERIC form is the id-dispatched external
  // grammar, variant prefix `81 <id>` over the declaration index). Pinned
  // by the converted oracle
  // `converted/read_side/tagged/select_expr_tests.rs`: the Add/Sub/Mul/Div
  // accept goldens (lines 58-113, each `81 <id> 82 00 <left> 01 <right>`
  // over the recursive members), Field (lines 114-121: `81 04 81 00 91 a1
  // 78`), the five Literal goldens (lines 139-223, each over the
  // already-slice `SelectExprValue`), the Field named-form golden (lines
  // 124-131) and the typed-error matrix (lines 247-269). The recursive
  // `Box<SelectExpr>` member of the Add/Sub/Mul/Div variants is admitted as
  // the EXACT member type text only (`generate-nested.ts` `memberTag`) —
  // never a general `Box` support — and resolves through the generated
  // graph itself (the slice tag `SelectExpr`). The recursion bound is the
  // EXISTING `SLICE_DEPTH_BUDGET` of `root/nested.ts` `readSliceValue`,
  // computed once from the generated table graph — never from input, and
  // no new or ad-hoc bound is introduced.
  'SelectExpr',
  // Round C4j2: `Pagination` by `converted/read_side/tagged/pagination_tests.rs` (65-380: numeric + named
  // twin bytes and rejects; `After` over the `QueryValue` and base58 `after_id` members) and `SelectItem`
  // by `converted/read_side/tagged/select_item_tests.rs` (109-617: exact bytes per variant and rejects;
  // the numeric null of an `input` FilterValue is `00`, a bare nil `c0` is refused).
  'Pagination', 'SelectItem',
  // Round C4k remainder: `Temporal` (`read/clause/temporal.rs` 26-52, derived,
  // `remote = Self` + `tag = "kind"` + `rename_all = "snake_case"` — the NAMED
  // form only; the NUMERIC form is the id-dispatched external grammar). Pinned
  // by the ReadQuery goldens (`read_query_tests.rs` FULL_NUMERIC bytes
  // `07 81 01 81 00 81 00 09` = `AsOf{at: Version(9)}` and FULL_NAMED
  // `"temporal":{"kind":"as_of","at":{"version":9}}`); it closes over the
  // already-slice `At` (C4gh) and `OrderDirection` enums.
  'Temporal',
  // C4l: the ReplResponse enum has its own root payload table after the Rust response goldens.
  'ReplResponse',
]);

/**
 * Round C4d: the CLOSED seed list of root NEWTYPE payload variants whose
 * single inner type is a slice EXTERNALLY TAGGED ENUM (`generate-ids.ts`
 * reads it): the widening is a round fact, so the variant joins ONLY
 * through this list — the same fail-closed rule as
 * `ROOT_ADAPTER_PAYLOAD_SEEDS`. The keys are ROOT-QUALIFIED (`<root>:<wire>`,
 * e.g. `DbRequest:repl`) — a bare variant wire name is ambiguous across the
 * two roots, whose variant id spaces are independent declarations. Seeded:
 * `DbRequest:repl` (DbRequest over
 * `ReplRequest`, pinned by the `repl_request_tests.rs` accept frames and
 * the shared admin-family vectors).
 */
export const ROOT_ENUM_PAYLOAD_SEEDS: ReadonlySet<string> = new Set(['DbRequest:repl', 'DbResponse:repl']);
