/**
 * The `BatchOp` adapter (round C4m, task #2030): the operation enum of every
 * `BatchRequest.queries` entry (`crates/query/shamir-query-types/src/ops/
 * batch/ops/batch_op.rs`, `#[derive(WireCodec)]`), pinned by the converted
 * oracles `converted/roots_side/execute_oracle_tests.rs` (BatchOp::Read =
 * `81 00`, Insert = `81 01`), `request_tests.rs` 620-649 (Batch = `81 42`,
 * ForEach = `81 43`) and `write_ops/deliver_mode_tests.rs` (Call payloads
 * via `CallOp`).
 *
 * Numeric wire rule — the WireCodec enum form: a ONE-ENTRY map
 * `{declaration_id: payload}`. `application_schema` is a supported external
 * enum payload with its own `{variant, ...}` object; `cancel_tx` is a bare u64.
 * Nested submission members still fail closed if their declared payload type
 * has no dictionary/adapter support.
 *
 * Named-form TS value: `{ variant: <wire>, ...payload }` — the payload
 * struct's fields merged beside the `variant` discriminator (the same
 * convention as the generated externally tagged enums); `cancel_tx`
 * carries its bare handle beside the discriminator.
 */

import { WireStrictError } from '../../primitives/errors.js';
import { type StrictReader } from '../../primitives/reader.js';
import { WireWriter } from '../../primitives/writer.js';
import { normalizeInt } from '../../root/common.js';
import { sliceCodec } from '../slice-codec.js';
import type { WireDictAdapter } from '../adapter.js';

const U64_MAX = 0xffff_ffff_ffff_ffffn;

/** The payloads the oracle encodes as a BARE u64 (newtype-over-u64 wrappers
 * resolve to their inner terminal on the numeric path): `cancel_tx`'s bare
 * handle and the transparent `RequestExecId`/`CursorId` wrappers of
 * `cancel_request`/`cancel_cursor_admin` — shared vectors `81 58 07` /
 * `81 59 07` / `81 5a 07` pin the identical `{id: 07}` frames. */
const BARE_U64_PAYLOADS: ReadonlySet<string> = new Set(['u64', 'RequestExecId', 'CursorId']);

/**
 * The variants whose payload is a generated ENUM (`ListOp`) rather than a
 * struct: a struct payload merges its members beside the discriminator
 * (the flat serde form), while an enum payload keeps its OWN
 * `{variant, …}` object under the discriminator key — merging it would
 * replace the `variant` discriminator with the inner enum's. Pinned against
 * `SLICE_EXT_ENUMS` by the bridge test
 * (`adapters/impl/c4d/bridge/__tests__/bridge-schema.test.ts`).
 */
export const BATCH_OP_ENUM_PAYLOADS: ReadonlySet<string> = new Set(['ListOp', 'SchemaMigrationAdminOp']);

/** The closed variant table, in declaration order: `[wire, payload]` where
 * the payload is the snapshot member type text, `'u64'` for the bare
 * handle; `undefined` remains a generic refusal state (none currently). */
export const BATCH_OP_VARIANTS: readonly (readonly [string, string | undefined])[] = [
  ['from', 'ReadQuery'],
  ['insert_into', 'InsertOp'],
  ['update', 'UpdateOp'],
  ['set', 'SetOp'],
  ['delete_from', 'DeleteOp'],
  ['create_db', 'CreateDbOp'],
  ['drop_db', 'DropDbOp'],
  ['create_repo', 'CreateRepoOp'],
  ['drop_repo', 'DropRepoOp'],
  ['rename_repo', 'RenameRepoOp'],
  ['alter_repo', 'AlterRepoOp'],
  ['rename_db', 'RenameDbOp'],
  ['create_table', 'CreateTableOp'],
  ['drop_table', 'DropTableOp'],
  ['rename_table', 'RenameTableOp'],
  ['create_index', 'CreateIndexOp'],
  ['drop_index', 'DropIndexOp'],
  ['rename_index', 'RenameIndexOp'],
  ['set_buffer_config', 'SetBufferConfigOp'],
  ['get_buffer_config', 'GetBufferConfigOp'],
  ['alter_buffer_config', 'AlterBufferConfigOp'],
  ['list', 'ListOp'],
  ['start_migration', 'StartMigrationOp'],
  ['commit_migration', 'CommitMigrationOp'],
  ['rollback_migration', 'RollbackMigrationOp'],
  ['migration_status', 'MigrationStatusOp'],
  ['create_user', 'CreateUserOp'],
  ['drop_user', 'DropUserOp'],
  ['grant_role', 'GrantRoleOp'],
  ['revoke_role', 'RevokeRoleOp'],
  ['chmod', 'ChmodOp'],
  ['chown', 'ChownOp'],
  ['chgrp', 'ChgrpOp'],
  ['create_group', 'CreateGroupOp'],
  ['drop_group', 'DropGroupOp'],
  ['rename_group', 'RenameGroupOp'],
  ['add_group_member', 'AddGroupMemberOp'],
  ['remove_group_member', 'RemoveGroupMemberOp'],
  ['access_tree', 'AccessTreeOp'],
  ['create_function', 'CreateFunctionOp'],
  ['drop_function', 'DropFunctionOp'],
  ['rename_function', 'RenameFunctionOp'],
  ['describe_function', 'DescribeFunctionOp'],
  ['export_function', 'ExportFunctionOp'],
  ['check_function', 'CheckFunctionOp'],
  ['alter_function', 'AlterFunctionOp'],
  ['create_validator', 'CreateValidatorOp'],
  ['drop_validator', 'DropValidatorOp'],
  ['rename_validator', 'RenameValidatorOp'],
  ['bind_validator', 'BindValidatorOp'],
  ['unbind_validator', 'UnbindValidatorOp'],
  ['list_validators', 'ListValidatorsOp'],
  ['set_table_schema', 'SetTableSchemaOp'],
  ['add_schema_rule', 'AddSchemaRuleOp'],
  ['remove_schema_rule', 'RemoveSchemaRuleOp'],
  ['get_table_schema', 'GetTableSchemaOp'],
  ['describe_table', 'DescribeTableOp'],
  ['describe_repo', 'DescribeRepoOp'],
  ['create_function_folder', 'CreateFunctionFolderOp'],
  ['rename_function_folder', 'RenameFunctionFolderOp'],
  ['interner_dump', 'InternerDumpOp'],
  ['interner_touch', 'InternerTouchOp'],
  ['purge_history', 'PurgeHistoryOp'],
  ['set_retention', 'SetRetentionOp'],
  ['changes_since', 'ChangesSinceOp'],
  ['call', 'CallOp'],
  ['batch', 'SubBatchOp'],
  ['for_each', 'ForEachOp'],
  ['subscribe', 'SubscribeOp'],
  ['unsubscribe', 'UnsubscribeOp'],
  ['create_replication_profile', 'CreateReplicationProfileOp'],
  ['drop_replication_profile', 'DropReplicationProfileOp'],
  ['create_publication', 'CreatePublicationOp'],
  ['drop_publication', 'DropPublicationOp'],
  ['create_subscription', 'CreateSubscriptionOp'],
  ['drop_subscription', 'DropSubscriptionOp'],
  ['alter_subscription', 'AlterSubscriptionOp'],
  ['list_publications', 'ListPublicationsOp'],
  ['list_subscriptions', 'ListSubscriptionsOp'],
  ['replication_status', 'ReplicationStatusOp'],
  ['application_schema', 'SchemaMigrationAdminOp'],
  ['start_backup', 'StartBackupOp'],
  ['backup_status', 'BackupStatusOp'],
  ['cancel_backup', 'CancelBackupOp'],
  ['list_activity', 'ListActivityReq'],
  ['start_export', 'StartExportOp'],
  ['export_status', 'ExportStatusOp'],
  ['cancel_export', 'CancelExportOp'],
  ['cancel_request', 'RequestExecId'],
  ['cancel_tx', 'u64'],
  ['cancel_cursor_admin', 'CursorId'],
  ['list_shape_stats', 'ListShapeStatsReq'],
  ['reset_shape_stats', 'ResetShapeStatsReq'],
  ['list_journal_holds', 'ListJournalHoldsOp'],
  ['cancel_journal_hold', 'CancelJournalHoldOp'],
];

function decodeError(message: string): WireStrictError {
  return new WireStrictError('decode', `BatchOp: ${message}`);
}

function variantByWire(wire: string): number {
  const index = BATCH_OP_VARIANTS.findIndex((candidate) => candidate[0] === wire);
  if (index < 0) throw new TypeError(`BatchOp named-form value names the undeclared variant "${wire}"`);
  return index;
}

/** Write one payload value by its resolved kind. */
function writePayload(writer: WireWriter, id: number, payloadType: string | undefined, raw: unknown, budget: number): void {
  if (payloadType === undefined) {
    throw new TypeError(`BatchOp variant "${BATCH_OP_VARIANTS[id]![0]}" is not supported by the TypeScript codec: its payload type has no dictionary entry and no converted TS-reachable oracle pins its bytes`);
  }
  if (BARE_U64_PAYLOADS.has(payloadType)) {
    if (typeof raw !== 'number' && typeof raw !== 'bigint') {
      throw new TypeError(`BatchOp variant "${BATCH_OP_VARIANTS[id]![0]}" requires a number or bigint handle`);
    }
    writer.writeUnsigned(raw);
    return;
  }
  // `InsertOp.values` is the CUSTOM serde site (`serialize_values`):
  // the builder/lowered named form carries the row maps under `values`;
  // the wire member is `records_idmsgpack`, one numeric QueryValue frame
  // per row (pinned-member-facts 'InsertOp.values'). Translate here so
  // BOTH the bridge-lowered form and a hand-written `values` form encode.
  if (payloadType === 'InsertOp' && typeof raw === 'object' && raw !== null && !Array.isArray(raw)
    && Array.isArray((raw as Record<string, unknown>)['values'])) {
    const record = { ...(raw as Record<string, unknown>) };
    const rows = record['values'] as unknown[];
    delete record['values'];
    record['records_idmsgpack'] = rows.map((row) => {
      const rowWriter = new WireWriter();
      sliceCodec().write(rowWriter, 'QueryValue', row, budget);
      return rowWriter.finish();
    });
    sliceCodec().write(writer, payloadType, record, budget);
    return;
  }
  sliceCodec().write(writer, payloadType, raw, budget);
}

export const BATCH_OP_ADAPTER: WireDictAdapter = {
  typeName: 'BatchOp',

  read(reader: StrictReader, budget: number): unknown {
    if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
    const marker = reader.peekByte();
    if (marker === undefined) throw decodeError('input ended at the BatchOp enum site');
    const isMap = (marker >= 0x80 && marker <= 0x8f) || marker === 0xde || marker === 0xdf;
    if (!isMap) throw decodeError('wire enum must be a one-entry map, not a scalar');
    const count = reader.readMapHeader();
    // The externally tagged enum grammar (`readExternalEnum`, Rust
    // `external_enum.rs`): an EMPTY map is `invalid-shape`; a MULTI-ENTRY map
    // is `multiple-entries` — never the generic `decode`.
    if (count === 0) throw new WireStrictError('invalid-shape', 'BatchOp: wire enum map must contain exactly one entry');
    if (count > 1) throw new WireStrictError('multiple-entries', 'BatchOp: wire enum map must contain exactly one entry');
    const id = reader.readIdentifier('BatchOp variant id');
    if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0 || id >= BATCH_OP_VARIANTS.length) {
      throw new WireStrictError('invalid-identifier', `BatchOp: no wire enum variant owns this identifier`);
    }
    const [wire, payloadType] = BATCH_OP_VARIANTS[id]!;
    let payload: unknown;
    if (BARE_U64_PAYLOADS.has(payloadType!)) {
      const value = reader.readU64();
      if (value < 0n || value > U64_MAX) throw decodeError(`cancel handle ${value} out of range for u64`);
      payload = normalizeInt(value);
    } else {
      payload = sliceCodec().read(reader, payloadType!, budget);
    }
    if (BATCH_OP_ENUM_PAYLOADS.has(payloadType!)) {
      return { variant: wire, [wire]: payload };
    }
    if (typeof payload !== 'object' || payload === null || Array.isArray(payload)) {
      return { variant: wire, [wire]: payload };
    }
    return { variant: wire, ...(payload as Record<string, unknown>) };
  },

  write(writer: WireWriter, value: unknown, budget: number): void {
    if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
    if (typeof value !== 'object' || value === null || Array.isArray(value)) {
      throw new TypeError('BatchOp requires a "variant"-discriminated object');
    }
    const record = value as Record<string, unknown>;
    const variantName = record['variant'];
    if (typeof variantName !== 'string') {
      throw new TypeError('BatchOp named-form value must carry the "variant" discriminator as a string');
    }
    const id = variantByWire(variantName);
    const [wire, payloadType] = BATCH_OP_VARIANTS[id]!;
    const payload: Record<string, unknown> = { ...record };
    delete payload['variant'];
    writer.writeMapHeader(1);
    writer.writeUnsigned(id);
    if (BARE_U64_PAYLOADS.has(payloadType!)) {
      const raw = payload[wire];
      if (typeof raw !== 'number' && typeof raw !== 'bigint') throw new TypeError(`BatchOp variant "${wire}" requires the bare handle beside its discriminator ("${wire}")`);
      writer.writeUnsigned(raw);
      return;
    }
    if (BATCH_OP_ENUM_PAYLOADS.has(payloadType!)) {
      const raw = record[wire];
      if (raw === undefined) throw new TypeError(`BatchOp variant "${wire}" requires its own "${wire}" enum object`);
      sliceCodec().write(writer, payloadType!, raw, budget);
      return;
    }
    // A struct payload carries its fields beside the discriminator; the
    // slice writer re-checks the exact declared field set (a member named like
    // the variant, e.g. `from`, is a real payload field and must stay).
    writePayload(writer, id, payloadType, payload, budget);
  },
};
