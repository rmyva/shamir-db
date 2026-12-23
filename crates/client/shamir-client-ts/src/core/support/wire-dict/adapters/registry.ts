/**
 * The CLOSED adapter registry of the wire dictionary (round C4c-2).
 *
 * `ADAPTERS` is frozen and holds EXACTLY the adapters implemented so far —
 * item 2 registers `TableRef` and `RecordId`; item 3 adds
 * `DurabilityOverride`; item 4 adds `TransactionInfo`. The registration set
 * must always equal the generated `SLICE_ADAPTERS` family
 * (`ids/generated/nested.gen.ts`) once every adapter exists — never exceed it, never
 * fall short of it silently for an adapter-owned type a caller can reach
 * (`getAdapter` fails closed on a missing entry).
 */

import type { WireDictAdapter } from './adapter.js';
import { DURABILITY_OVERRIDE_ADAPTER } from './impl/c4c2/durability-override.js';
import { RECORD_ID_ADAPTER } from './impl/c4c2/record-id.js';
import { TABLE_REF_ADAPTER } from './impl/c4c2/table-ref.js';
import { TRANSACTION_INFO_ADAPTER } from './impl/c4c2/transaction-info.js';
import { FILTER_ADAPTER } from './impl/c4e/filter.js';
import { FILTER_VALUE_ADAPTER } from './impl/c4e/filter-value.js';
import { DVAL_ADAPTER } from './impl/c4e/dval.js';
import {
  LIST_ACTIVITY_REQ_ADAPTER,
  LIST_SHAPE_STATS_REQ_ADAPTER,
  RESET_SHAPE_STATS_REQ_ADAPTER,
} from './impl/c4d/requests.js';
import { BYTE_BUF_ADAPTER } from './impl/c4hi/byte-buf.js';
// Round C4j: the two data-terminal adapters (the round subfolder `impl/c4j/`).
import { INSERTED_RECORD_ADAPTER } from './impl/c4j/inserted-record.js';
import { QUERY_VALUE_ADAPTER } from './impl/c4j/query-value.js';
// Round C4k: the FieldRuleDto flat-21-field adapter and the QueryRecord
// passthrough record terminal (the round subfolder `impl/c4k/`; the
// QueryRecord exact literals are `converted/read_side/core/
// query_record_tests.rs`). The adapter scope stays the QueryRecord
// TERMINAL only; the `record` ROOT variant is owned by the root codec
// (cursor_roots_tests.rs RECORD_NUMERIC pins its exact bytes).
import { FIELD_RULE_DTO_ADAPTER } from './impl/c4k/field-rule-dto.js';
import { QUERY_RECORD_ADAPTER } from './impl/c4k/query-record.js';
// Round C4l: the replication ROOT enum adapters (ReplRequest/ReplResponse)
// and the five adapter-owned structs (BatchResponse and the four
// SchemaMigration* members; their modules live in `impl/c4l/`).
import { BATCH_RESPONSE_ADAPTER } from './impl/c4l/batch-response.js';
import { SCHEMA_MIGRATION_ADMIN_OP_ADAPTER } from './impl/c4d/schema-migration-admin-op.js';
import { SCHEMA_MIGRATION_FUNCTION_DEPENDENCIES_ADAPTER } from './impl/c4l/schema-migration-function-dependencies.js';
import { SCHEMA_MIGRATION_METADATA_ADAPTER } from './impl/c4l/schema-migration-metadata.js';
import { SCHEMA_MIGRATION_OP_ADAPTER } from './impl/c4l/schema-migration-op.js';
import { SCHEMA_MIGRATION_SUBMISSION_ADAPTER } from './impl/c4l/schema-migration-submission.js';
import { REPL_REQUEST_ADAPTER, REPL_RESPONSE_ADAPTER } from './impl/c4l/repl-roots.js';
// Round C4m: the batch request graph adapters (the recursive batch component
// and the subscribe shapes; their modules live in `c4m/`). The adapters
// resolve their peer adapters through the deferred slice codec, never
// through direct imports, so the `BatchRequest → QueryEntry → BatchOp →
// SubBatchOp/ForEachOp → BatchRequest` cycle stays load-safe.
import { BATCH_REQUEST_ADAPTER } from './c4m/batch-request.js';
import { QUERY_ENTRY_ADAPTER } from './c4m/query-entry.js';
import { SUB_BATCH_OP_ADAPTER } from './c4m/sub-batch-op.js';
import { FOR_EACH_OP_ADAPTER } from './c4m/for-each-op.js';
import { BATCH_OP_ADAPTER } from './c4m/batch-op.js';
import { DELIVER_MODE_ADAPTER } from './c4m/subscribe/deliver-mode.js';
import { SUBSCRIBE_OP_ADAPTER } from './c4m/subscribe/subscribe-op.js';
import { SUBSCRIPTION_SOURCE_ADAPTER } from './c4m/subscribe/subscription-source.js';
import { WIRE_FAULT_ADAPTER } from './impl/c4k/subscription/grant.js';

const REGISTERED: Readonly<Record<string, WireDictAdapter>> = {
  [DURABILITY_OVERRIDE_ADAPTER.typeName]: DURABILITY_OVERRIDE_ADAPTER,
  [TABLE_REF_ADAPTER.typeName]: TABLE_REF_ADAPTER,
  [RECORD_ID_ADAPTER.typeName]: RECORD_ID_ADAPTER,
  [TRANSACTION_INFO_ADAPTER.typeName]: TRANSACTION_INFO_ADAPTER,
  // Round C4e: the Filter strongly connected component adapters.
  [FILTER_ADAPTER.typeName]: FILTER_ADAPTER,
  [FILTER_VALUE_ADAPTER.typeName]: FILTER_VALUE_ADAPTER,
  // Round C4d: the three hand-written admin request adapters (the round
  // subfolder `impl/c4d/`).
  [LIST_ACTIVITY_REQ_ADAPTER.typeName]: LIST_ACTIVITY_REQ_ADAPTER,
  [LIST_SHAPE_STATS_REQ_ADAPTER.typeName]: LIST_SHAPE_STATS_REQ_ADAPTER,
  [RESET_SHAPE_STATS_REQ_ADAPTER.typeName]: RESET_SHAPE_STATS_REQ_ADAPTER,
  // Round C4hi: the raw-bin serde_bytes `ByteBuf` adapter (the round
  // subfolder `impl/c4hi/`).
  [BYTE_BUF_ADAPTER.typeName]: BYTE_BUF_ADAPTER,
  // Round C4j: the two data-terminal adapters.
  [INSERTED_RECORD_ADAPTER.typeName]: INSERTED_RECORD_ADAPTER,
  [QUERY_VALUE_ADAPTER.typeName]: QUERY_VALUE_ADAPTER,
  // Round C4k: the flat-21-field `FieldRuleDto` adapter and the
  // `QueryRecord` passthrough record terminal.
  [FIELD_RULE_DTO_ADAPTER.typeName]: FIELD_RULE_DTO_ADAPTER,
  [QUERY_RECORD_ADAPTER.typeName]: QUERY_RECORD_ADAPTER,
  // Round C4l: the replication ROOT enum adapters and the five
  // adapter-owned structs (BatchResponse + the SchemaMigration* family).
  [REPL_REQUEST_ADAPTER.typeName]: REPL_REQUEST_ADAPTER,
  [REPL_RESPONSE_ADAPTER.typeName]: REPL_RESPONSE_ADAPTER,
  [BATCH_RESPONSE_ADAPTER.typeName]: BATCH_RESPONSE_ADAPTER,
  [SCHEMA_MIGRATION_ADMIN_OP_ADAPTER.typeName]: SCHEMA_MIGRATION_ADMIN_OP_ADAPTER,
  [SCHEMA_MIGRATION_SUBMISSION_ADAPTER.typeName]: SCHEMA_MIGRATION_SUBMISSION_ADAPTER,
  [SCHEMA_MIGRATION_METADATA_ADAPTER.typeName]: SCHEMA_MIGRATION_METADATA_ADAPTER,
  [SCHEMA_MIGRATION_FUNCTION_DEPENDENCIES_ADAPTER.typeName]: SCHEMA_MIGRATION_FUNCTION_DEPENDENCIES_ADAPTER,
  [SCHEMA_MIGRATION_OP_ADAPTER.typeName]: SCHEMA_MIGRATION_OP_ADAPTER,
  // Round C4m: the batch request graph adapters (BatchRequest + the
  // recursive batch component and the subscribe shapes).
  [BATCH_REQUEST_ADAPTER.typeName]: BATCH_REQUEST_ADAPTER,
  [QUERY_ENTRY_ADAPTER.typeName]: QUERY_ENTRY_ADAPTER,
  [SUB_BATCH_OP_ADAPTER.typeName]: SUB_BATCH_OP_ADAPTER,
  [FOR_EACH_OP_ADAPTER.typeName]: FOR_EACH_OP_ADAPTER,
  [BATCH_OP_ADAPTER.typeName]: BATCH_OP_ADAPTER,
  [DELIVER_MODE_ADAPTER.typeName]: DELIVER_MODE_ADAPTER,
  [SUBSCRIBE_OP_ADAPTER.typeName]: SUBSCRIBE_OP_ADAPTER,
  // `SubscriptionSource` has a CUSTOM serde impl (source.rs 74-120): the
  // write order {0, 2, 4} and the None filter hole are adapter-owned.
  [SUBSCRIPTION_SOURCE_ADAPTER.typeName]: SUBSCRIPTION_SOURCE_ADAPTER,
  // The adapter-owned value terminal `DVal` and the flat numeric `WireFault`.
  [DVAL_ADAPTER.typeName]: DVAL_ADAPTER,
  [WIRE_FAULT_ADAPTER.typeName]: WIRE_FAULT_ADAPTER,
};

/**
 * The registered adapters, keyed by the owned Rust type name (a
 * `SLICE_ADAPTERS` key). Frozen.
 */
export const ADAPTERS: Readonly<Record<string, WireDictAdapter>> = Object.freeze(REGISTERED);

/**
 * The adapter owning `typeName`, or a fail-closed error when none is
 * registered (an adapter-owned type reaching the runtime before its adapter
 * is a wiring bug, not a decode error).
 */
export function getAdapter(typeName: string): WireDictAdapter {
  // Own keys only: a type named `constructor`/`toString` must not resolve to
  // an inherited `Object.prototype` member.
  if (!Object.hasOwn(ADAPTERS, typeName)) {
    throw new Error(`wire dictionary adapters: no adapter registered for "${typeName}"`);
  }
  return ADAPTERS[typeName];
}
