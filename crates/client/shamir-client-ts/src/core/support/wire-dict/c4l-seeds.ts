// C4l's canonical seed module: the round's adapter-owned oracle seeds, their
// kebab-case module names, the root-enum adapter family and the slice
// additions (mirrors: `adapter-mirror.ts`, consumed by `generate-nested.ts`
// and the drift/nested-adapter tests).

// C4n ownership stays in the C4l adapter lane: Rust admin_op.rs derives
// WireCodec for this enum; converted schema_migration_admin_op_tests.rs pins
// numeric status, plan, and apply vectors (variant ids 0/1/2).
export const C4L_ADAPTER_ORACLE_SEEDS: ReadonlySet<string> = new Set([
  'BatchResponse', 'SchemaMigrationSubmission', 'SchemaMigrationMetadata', 'SchemaMigrationFunctionDependencies', 'SchemaMigrationOp', 'SchemaMigrationAdminOp',
]);

export const C4L_ADAPTER_MODULE_NAMES: Readonly<Record<string, string>> = {
  BatchResponse: 'batch-response',
  SchemaMigrationSubmission: 'schema-migration-submission',
  SchemaMigrationMetadata: 'schema-migration-metadata',
  SchemaMigrationFunctionDependencies: 'schema-migration-function-dependencies',
  SchemaMigrationOp: 'schema-migration-op',
  // Rust WireCodec-derived adjacently-tagged admin enum; converted
  // schema_migration_admin_op_tests.rs pins status/plan/apply numeric frames.
  SchemaMigrationAdminOp: 'schema-migration-admin-op',
};

export const C4L_ROOT_ENUM_ADAPTER_NAMES: Readonly<Record<string, string>> = {
  ReplRequest: 'root-enum',
  ReplResponse: 'root-enum',
};

// Round C4m additions to the pre-existing C4k seed inventories.
export const C4L_SLICE_ADDITIONS: ReadonlySet<string> = new Set([
  'ReplResponse',
  'ReplRepoInfo',
  'CreatePublicationOp',
  'ReplScope',
]);

// ── Round C4m (task #2030): the batch request graph ────────────────────────
// The closed adapter-owned seed set of the recursive batch component and the
// subscribe shapes (`BatchRequest`, `QueryEntry`, `SubBatchOp`, `ForEachOp`,
// `BatchOp`, `DeliverMode`, `SubscribeOp`), pinned by the converted Rust
// oracles `converted/roots_side/execute_oracle_tests.rs` (FRAME A/B/C),
// `request_tests.rs` 620-748 (the nested TxExecute goldens),
// `write_ops/{deliver_mode,for_each_op,subscribe_op}_tests.rs`. The types
// stay OUT of the slice tables (the fixed-point rule skips the seed set);
// their members resolve through the runtime registry exactly like the C4l
// adapter family. Mirrors: `ids/__tests__/adapter-mirror.ts`
// (`C4M_ADAPTER_MODULES_MIRROR`) and `ids/__tests__/ids-drift.test.ts`
// (`ADAPTER_SEEDS`).

export const C4M_ADAPTER_ORACLE_SEEDS: ReadonlySet<string> = new Set([
  'BatchRequest',
  'QueryEntry',
  'SubBatchOp',
  'ForEachOp',
  'BatchOp',
  'DeliverMode',
  'SubscribeOp',
  // The custom serde of source.rs 74-120 (write order {0, 2, 4}, the None
  // filter hole) makes the source adapter-owned, no longer a slice struct.
  'SubscriptionSource',
]);

/** The snapshot `impl` each C4m seed must carry (fail-closed emission). */
export const C4M_ADAPTER_IMPL: Readonly<Record<string, string>> = {
  BatchRequest: 'derived',
  QueryEntry: 'hand_written',
  SubBatchOp: 'derived',
  ForEachOp: 'derived',
  BatchOp: 'hand_written',
  DeliverMode: 'derived',
  SubscribeOp: 'derived',
  SubscriptionSource: 'custom numeric codec',
};

export const C4M_ADAPTER_MODULE_NAMES: Readonly<Record<string, string>> = {
  BatchRequest: 'batch-request',
  QueryEntry: 'query-entry',
  SubBatchOp: 'sub-batch-op',
  ForEachOp: 'for-each-op',
  BatchOp: 'batch-op',
  DeliverMode: 'deliver-mode',
  SubscribeOp: 'subscribe-op',
  SubscriptionSource: 'subscription-source',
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
 *
 * Moved here from `./ids/nested-seeds.ts` (task #2656 layout split) to keep
 * the seed module within its 1000-line budget: this module is
 * dependency-free (no imports), so `nested-seeds.ts` re-exports it one-way
 * and `ids/pinned-member-facts.ts` depends one-way on `nested-seeds.ts` —
 * no ESM cycle. The set entries are unchanged byte for byte.
 */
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
  // `server_metrics` (#2831): the vector `dbresponse-server-metrics` pins both newtype
  // variants (`81 00 <u64>` a counter, `81 01 <f64>` a gauge).
  'MetricValue',
]);
