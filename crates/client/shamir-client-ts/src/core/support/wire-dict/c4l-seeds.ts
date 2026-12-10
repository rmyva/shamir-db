// C4l's canonical seed module: the round's adapter-owned oracle seeds, their
// kebab-case module names, the root-enum adapter family and the slice
// additions (mirrors: `adapter-mirror.ts`, consumed by `generate-nested.ts`
// and the drift/nested-adapter tests).

export const C4L_ADAPTER_ORACLE_SEEDS: ReadonlySet<string> = new Set([
  'BatchResponse', 'SchemaMigrationSubmission', 'SchemaMigrationMetadata', 'SchemaMigrationFunctionDependencies', 'SchemaMigrationOp',
]);

export const C4L_ADAPTER_MODULE_NAMES: Readonly<Record<string, string>> = {
  BatchResponse: 'batch-response',
  SchemaMigrationSubmission: 'schema-migration-submission',
  SchemaMigrationMetadata: 'schema-migration-metadata',
  SchemaMigrationFunctionDependencies: 'schema-migration-function-dependencies',
  SchemaMigrationOp: 'schema-migration-op',
};

export const C4L_ROOT_ENUM_ADAPTER_NAMES: Readonly<Record<string, string>> = {
  ReplRequest: 'root-enum',
  ReplResponse: 'root-enum',
};

// Round C4l additions to the pre-existing C4k seed inventories.
export const C4L_SLICE_ADDITIONS: ReadonlySet<string> = new Set([
  'ReplResponse',
  'ReplRepoInfo',
  'CreatePublicationOp',
  'ReplScope',
]);
