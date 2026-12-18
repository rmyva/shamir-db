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
