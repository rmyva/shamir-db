/** Users, rights, replication, backups, activity, the server's own logs and the migrations of the application schema. */

import {
  cancelCursorAdmin, cancelRequest, cancelTx, listActivity, listShapeStats, readAudit, readLog, resetShapeStats,
  serverMetrics,
} from '../../../../../builders/admin/activity/wire.js';
import {
  accessTree, addGroupMember, chgrp, chmod, chown, createGroup, createUser, dropGroup, dropUser, grantRole, groupId,
  groupName, refCompiler, refDatabase, refFunction, refFunctionFolder, refFunctionNamespace, refStore, refTable,
  removeGroupMember, renameGroup, revokeRole,
} from '../../../../../builders/admin/admin.js';
import { migrationDdl, schemaMigration } from '../../../../../builders/admin/schema-migration/model/index.js';
import {
  applicationSchemaPlan, applicationSchemaStatus, applyApplicationSchemaMigration, schemaMigrationSubmission,
} from '../../../../../builders/admin/schema-migration/wire.js';
import {
  backupStatus, cancelBackup, cancelExport, exportStatus, startBackup, startExport,
} from '../../../../../builders/ddl/index.js';
import {
  alterSubscription, cancelJournalHold, dropPublication, dropReplicationProfile, dropSubscription, listJournalHolds,
  listPublications, listSubscriptions, publication, replicationProfile, replicationStatus, replScope, replStream,
  subscription,
} from '../../../../../builders/stream/replication.js';
import type { ResourceRef } from '../../../../../types/access/admin.js';
import type { NamedCase } from '../build-row.js';
import { bytes, operation, RECORD_ID, signer } from '../support/requests.js';

const resources: readonly (readonly [variant: string, resource: ResourceRef])[] = [
  ['Database', refDatabase('app')],
  ['Store', refStore('app', 'main')],
  ['Function', refFunction('text/slug')],
  ['FunctionFolder', refFunctionFolder(['reports', 'daily'])],
  ['FunctionNamespace', refFunctionNamespace()],
  ['Compiler', refCompiler()],
];

const access: readonly NamedCase[] = [
  operation('create_user', () => createUser(signer, 'alice', 'not-a-secret', { roles: ['reader'], database: 'app' })),
  operation('create_user', () => createUser(signer, 'bob', 'not-a-secret'), { name: 'create_user without roles' }),
  operation('drop_user', () => dropUser(signer, 'alice', { if_exists: true })),
  operation('grant_role', () => grantRole(signer, 'writer', 'alice')),
  operation('revoke_role', () => revokeRole(signer, 'writer', 'alice')),
  operation('chmod', () => chmod(signer, refTable('app', 'main', 'users'), 0o640), { covers: ['ResourceRef:Table'] }),
  ...resources.map(([variant, resource]) => operation('chmod', () => chmod(signer, resource, 0o755), {
    name: `chmod of a ${variant}`,
    covers: [`ResourceRef:${variant}`],
  })),
  operation('chown', () => chown(signer, refDatabase('app'), (1n << 64n) - 1n)),
  operation('chgrp', () => chgrp(signer, refStore('app', 'main'), 4)),
  // The member is always written: null takes the group away.
  operation('chgrp', () => chgrp(signer, refStore('app', 'main'), null), { name: 'chgrp to no group' }),
  operation('create_group', () => createGroup(signer, 'operators')),
  operation('drop_group', () => dropGroup(signer, groupName('operators'), { if_exists: true }), {
    covers: ['GroupRef:Name'],
  }),
  operation('rename_group', () => renameGroup(signer, groupId(4), 'operators'), { covers: ['GroupRef:Id'] }),
  operation('add_group_member', () => addGroupMember(signer, groupName('operators'), 17)),
  operation('remove_group_member', () => removeGroupMember(signer, groupId(4), (1n << 53n) + 1n)),
  operation('access_tree', () => accessTree({ depth: 2, db: 'app' })),
  operation('access_tree', () => accessTree(), { name: 'access_tree of the server' }),
];

const replication: readonly NamedCase[] = [
  operation('create_replication_profile', () => replicationProfile('edge', [
    replStream(replScope('app', { repo: 'main' })),
    replStream(replScope('app', { repo: 'main', table: 'users' }), 'push', 'read_write'),
    replStream(replScope('logs'), 'both', 'read_write'),
  ]), {
    covers: [
      'ReplDirection:pull', 'ReplDirection:push', 'ReplDirection:both', 'ReplMode:read_only', 'ReplMode:read_write',
    ],
  }),
  operation('drop_replication_profile', () => dropReplicationProfile(signer, 'edge')),
  operation('create_publication', () => publication('app_main', [replScope('app', { repo: 'main' })])),
  operation('drop_publication', () => dropPublication(signer, 'app_main')),
  operation('create_subscription', () => subscription('edge_1', {
    upstream: 'leader.example.com:8443', publication: 'app_main', profile: 'edge', paused: true,
  })),
  operation('drop_subscription', () => dropSubscription(signer, 'edge_1', { confirmQuarantine: true })),
  operation('alter_subscription', () => alterSubscription('edge_1', { set_profile: 'edge2' }), {
    covers: ['SubAction:set_profile'],
  }),
  operation('alter_subscription', () => alterSubscription('edge_1', 'pause'), {
    name: 'alter_subscription to pause', covers: ['SubAction:pause'],
  }),
  operation('alter_subscription', () => alterSubscription('edge_1', 'resume'), {
    name: 'alter_subscription to resume', covers: ['SubAction:resume'],
  }),
  operation('list_publications', listPublications),
  operation('list_subscriptions', listSubscriptions),
  operation('replication_status', replicationStatus),
  operation('list_journal_holds', () => listJournalHolds('main')),
  operation('cancel_journal_hold', () => cancelJournalHold('main', 'hold-7')),
];

const jobs: readonly NamedCase[] = [
  operation('start_backup', () => startBackup('nightly')),
  operation('backup_status', backupStatus),
  operation('cancel_backup', cancelBackup),
  operation('start_export', () => startExport('app', {
    repo: 'main', table: 'users', schemaOnly: true, includeArtifacts: true,
  })),
  operation('start_export', () => startExport('app'), { name: 'start_export of the database' }),
  operation('export_status', exportStatus),
  operation('cancel_export', cancelExport),
  operation('list_activity', () => listActivity({ scope: 'own', kind: 'all', limit: 20, continuation: 'page-2' }), {
    covers: ['ActivityScope:own', 'ActivityKind:all'],
  }),
  ...(['sessions', 'requests', 'transactions', 'cursors'] as const).map((kind) =>
    operation('list_activity', () => listActivity({ scope: 'all', kind }), {
      name: `list_activity of ${kind}`,
      covers: ['ActivityScope:all', `ActivityKind:${kind}`],
    })),
  operation('cancel_request', () => cancelRequest(77)),
  operation('cancel_tx', () => cancelTx((1n << 64n) - 1n)),
  operation('cancel_cursor_admin', () => cancelCursorAdmin(12n)),
  operation('list_shape_stats', () => listShapeStats({ repo: 'main', limit: 10 })),
  operation('reset_shape_stats', () => resetShapeStats('main')),
];

/** Beyond 2^53, as every time of today in nanoseconds. */
const times = { from_time_ns: 1_700_000_000_000_000_000n, through_time_ns: 1_700_000_060_000_000_000n };

const server: readonly NamedCase[] = [
  operation('read_log', () => readLog({
    source: 'file', min_level: 'warn', target_prefix: 'shamir_server', substring: 'refused', ...times,
    limit: 50, continuation: 'page-2',
  }), { covers: ['LogSource:file', 'LogLevel:warn'] }),
  operation('read_log', () => readLog(), { name: 'read_log of the newest lines' }),
  ...(['trace', 'debug', 'info', 'error'] as const).map((level) =>
    operation('read_log', () => readLog({ source: 'ring', min_level: level }), {
      name: `read_log from ${level}`,
      covers: ['LogSource:ring', `LogLevel:${level}`],
    })),
  operation('read_audit', () => readAudit({
    ...times, user: 'alice', event: 'restore', result: 'ok', limit: 50, continuation: 'page-2',
  })),
  operation('read_audit', () => readAudit(), { name: 'read_audit of the newest records' }),
  operation('server_metrics', () => serverMetrics({ name_prefix: 'shamir_', limit: 50 })),
  operation('server_metrics', () => serverMetrics(), { name: 'server_metrics without a filter' }),
];

const target = { database_identity: RECORD_ID };
const checksum = (byte: number): number[] => Array<number>(32).fill(byte);

/** Every step that has no field names: see `WITHOUT_ROW` in `coverage.ts` for the others. */
const steps = [
  migrationDdl.createTable('users', { if_not_exists: true, retention: { max_count: 10 } }),
  migrationDdl.dropTable('old', { if_exists: true, cascade: true }),
  migrationDdl.renameTable('people', 'persons', { repo: 'second' }),
  migrationDdl.dropIndex('users', 'by_city', { if_exists: true }),
  migrationDdl.renameIndex('users', 'by_age', 'age'),
  migrationDdl.setTableSchema('users', []),
  migrationDdl.createFunction('text/slug', { source: 'return 1', lang: 'shamir' }),
  migrationDdl.dropFunction('text/trim', { if_exists: true }),
  migrationDdl.renameFunction('text/a', 'text/b'),
  migrationDdl.checkFunction({ source: 'return 1', lang: 'shamir' }),
  migrationDdl.alterFunction('text/slug', 'now'),
  migrationDdl.createValidator('check', { source: 'return true', lang: 'shamir' }),
  migrationDdl.dropValidator('old_check', { if_exists: true }),
  migrationDdl.renameValidator('a', 'b'),
  migrationDdl.bindValidator('check', 'users', ['insert'], 10, { db: 'app' }),
  migrationDdl.unbindValidator('check', { db: 'app', table: 'users' }),
];

const migrations: readonly NamedCase[] = [
  operation('application_schema', () => applicationSchemaStatus(target), {
    name: 'application_schema_status', covers: ['SchemaMigrationAdminOp:application_schema_status'],
  }),
  operation('application_schema', () => applicationSchemaPlan(target, { ordinal: 0, checksum: checksum(0) }, [
    schemaMigrationSubmission(
      schemaMigration('m1', 1, 'first', steps, [{ function: 'text/slug', depends_on: ['text/trim'] }]),
      checksum(5),
    ),
  ]), {
    name: 'application_schema_plan',
    covers: [
      'SchemaMigrationAdminOp:application_schema_plan',
      ...steps.map(({ operation: step }) => `SchemaMigrationOp:${step}`),
    ],
  }),
  operation('application_schema', () => applyApplicationSchemaMigration(
    target,
    { migration_id: 'm1', ordinal: 1, checksum: checksum(5) },
    4,
    schemaMigrationSubmission(schemaMigration('m2', 2, 'second', []), bytes(32)),
  ), {
    name: 'application_schema_apply', covers: ['SchemaMigrationAdminOp:apply_application_schema_migration'],
  }),
];

export const admin: readonly NamedCase[] = [...access, ...replication, ...jobs, ...server, ...migrations];
