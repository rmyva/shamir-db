/**
 * Public surface of the wire-dict adapters (re-exports only; see
 * `adapter.ts` for the closed interface and `registry.ts` for the closed
 * registry).
 */

export type { WireDictAdapter } from './adapter.js';
export { ADAPTERS, getAdapter } from './registry.js';
export { TABLE_REF_ADAPTER } from './impl/c4c2/table-ref.js';
export { RECORD_ID_ADAPTER } from './impl/c4c2/record-id.js';
export { DURABILITY_OVERRIDE_ADAPTER } from './impl/c4c2/durability-override.js';
export { TRANSACTION_INFO_ADAPTER } from './impl/c4c2/transaction-info.js';
export { FILTER_ADAPTER } from './impl/c4e/filter.js';
export { FILTER_VALUE_ADAPTER } from './impl/c4e/filter-value.js';
export { DVAL_ADAPTER } from './impl/c4e/dval.js';
// Round C4d: the three hand-written admin request adapters.
export {
  LIST_ACTIVITY_REQ_ADAPTER,
  LIST_SHAPE_STATS_REQ_ADAPTER,
  RESET_SHAPE_STATS_REQ_ADAPTER,
} from './impl/c4d/requests.js';
// Round C4hi: the raw-bin serde_bytes `ByteBuf` adapter.
export { BYTE_BUF_ADAPTER } from './impl/c4hi/byte-buf.js';
// Round C4j: the two data-terminal adapters.
export { INSERTED_RECORD_ADAPTER } from './impl/c4j/inserted-record.js';
export { QUERY_VALUE_ADAPTER } from './impl/c4j/query-value.js';
// Round C4k: the flat-21-field FieldRuleDto adapter and the QueryRecord
// passthrough record terminal (exact literals: query_record_tests.rs).
export { FIELD_RULE_DTO_ADAPTER } from './impl/c4k/field-rule-dto.js';
export { QUERY_RECORD_ADAPTER } from './impl/c4k/query-record.js';
// Round C4l: the replication ROOT enum adapters (ReplRequest/ReplResponse).
export { REPL_REQUEST_ADAPTER, REPL_RESPONSE_ADAPTER } from './impl/c4l/repl-roots.js';
// Round C4l: the five adapter-owned structs (BatchResponse and the
// SchemaMigration* family).
export { BATCH_RESPONSE_ADAPTER } from './impl/c4l/batch-response.js';
export { SCHEMA_MIGRATION_ADMIN_OP_ADAPTER } from './impl/c4d/schema-migration-admin-op.js';
export { SCHEMA_MIGRATION_SUBMISSION_ADAPTER } from './impl/c4l/schema-migration-submission.js';
export { SCHEMA_MIGRATION_METADATA_ADAPTER } from './impl/c4l/schema-migration-metadata.js';
export { SCHEMA_MIGRATION_FUNCTION_DEPENDENCIES_ADAPTER } from './impl/c4l/schema-migration-function-dependencies.js';
export { SCHEMA_MIGRATION_OP_ADAPTER } from './impl/c4l/schema-migration-op.js';
// Round C4m: the batch request graph adapters (the round subfolder `c4m/` —
// `impl/` is at its seven-entry layout limit). Peers resolve through the
// deferred slice codec, so the recursion cycle stays load-safe.
export { BATCH_REQUEST_ADAPTER } from './c4m/batch-request.js';
export { QUERY_ENTRY_ADAPTER } from './c4m/query-entry.js';
export { SUB_BATCH_OP_ADAPTER } from './c4m/sub-batch-op.js';
export { FOR_EACH_OP_ADAPTER } from './c4m/for-each-op.js';
export { BATCH_OP_ADAPTER } from './c4m/batch-op.js';
export { DELIVER_MODE_ADAPTER } from './c4m/subscribe/deliver-mode.js';
export { SUBSCRIBE_OP_ADAPTER } from './c4m/subscribe/subscribe-op.js';
export { WIRE_FAULT_ADAPTER } from './impl/c4k/subscription/grant.js';
