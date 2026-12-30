import type { NamedCase } from '../build-row.js';
import { admin as adminBuilders } from '../../../../../../builders/admin/admin.js';
import {
  addAuthKey,
  assertEd25519PublicKey,
  assertEd25519Signature,
  beginAuthKeyEnrollment,
  listAuthKeys,
  revokeAuthKey,
} from '../../../../../../builders/admin/auth-key/wire.js';
import { listActivity, cancelRequest, cancelTx, cancelCursorAdmin, listShapeStats, resetShapeStats } from '../../../../../../builders/admin/activity/wire.js';
import { applicationSchemaPlan, applicationSchemaStatus, applyApplicationSchemaMigration } from '../../../../../../builders/admin/schema-migration/wire.js';
import { canonicalDbRequest } from '../../../../../../protocol/hmac.js';
import { cancelBackup, cancelExport, exportStatus, startBackup, startExport, backupStatus } from '../../../../../../builders/ddl/ddl-misc.js';
import {
  alterSubscription,
  cancelJournalHold,
  dropPublication,
  dropReplicationProfile,
  dropSubscription,
  listJournalHolds,
  listPublications,
  listSubscriptions,
  publication,
  replScope,
  replStream,
  replicationProfile,
  replicationStatus,
  subscription,
} from '../../../../../../builders/stream/replication.js';
import { execute as a } from '../../fixtures.js';

/** Stable test-only signer: encode the canonical input so each op gets a reproducible tag. */
const signer = {
  hmacTagHex: (canonical: Uint8Array) => {
    let hash = 0x811c9dc5;
    for (const byte of canonical) hash = Math.imul(hash ^ byte, 0x01000193) >>> 0;
    return hash.toString(16).padStart(8, '0').repeat(8);
  },
};

const publicKey = Uint8Array.from({ length: 32 }, (_, index) => index + 1);
const signature = Uint8Array.from({ length: 64 }, (_, index) => index + 1);
assertEd25519PublicKey(publicKey);
assertEd25519Signature(signature);

/** Users, roles, group membership and ACL: all 13 access BatchOp variants. */
const accessControl: NamedCase = {
  name: 'admin-users-roles-rights',
  covers: [
    'op:create_user', 'op:drop_user', 'op:grant_role', 'op:revoke_role',
    'op:chmod', 'op:chown', 'op:chgrp', 'op:create_group', 'op:drop_group',
    'op:rename_group', 'op:add_group_member', 'op:remove_group_member', 'op:access_tree',
  ],
  dictionary: 'empty',
  request: () => a({
    create_user: adminBuilders.createUser(signer, 'alice', 'not-a-real-secret', { roles: ['reader'], database: 'app' }),
    drop_user: adminBuilders.dropUser(signer, 'former_user', { if_exists: true }),
    grant_role: adminBuilders.grantRole(signer, 'writer', 'alice'),
    revoke_role: adminBuilders.revokeRole(signer, 'reader', 'alice'),
    chmod: adminBuilders.chmod(signer, adminBuilders.refTable('app', 'main', 'users'), 0o640),
    chown: adminBuilders.chown(signer, adminBuilders.refDatabase('app'), 17),
    chgrp: adminBuilders.chgrp(signer, adminBuilders.refStore('app', 'main'), 4),
    create_group: adminBuilders.createGroup(signer, 'operators'),
    drop_group: adminBuilders.dropGroup(signer, adminBuilders.groupName('former_operators'), { if_exists: true }),
    rename_group: adminBuilders.renameGroup(signer, adminBuilders.groupId(4), 'operators'),
    add_group_member: adminBuilders.addGroupMember(signer, adminBuilders.groupName('operators'), 17),
    remove_group_member: adminBuilders.removeGroupMember(signer, adminBuilders.groupName('operators'), 18),
    access_tree: adminBuilders.accessTree({ depth: 2, db: 'app' }),
  }),
};

/** Auth-key requests are top-level DbRequest variants, not BatchOps. */
const authKeyList: NamedCase = {
  name: 'admin-auth-keys-list',
  covers: ['root:list_auth_keys'],
  request: () => listAuthKeys({ forUser: 'alice' }),
};
const authKeyEnrollment: NamedCase = {
  name: 'admin-auth-key-enrollment',
  covers: ['root:begin_auth_key_enrollment'],
  request: () => beginAuthKeyEnrollment(publicKey, 'named-vector-key', { forUser: 'alice', algorithm: 'ed25519' }),
};
const authKeyAdd: NamedCase = {
  name: 'admin-auth-key-add',
  covers: ['root:add_auth_key'],
  request: () => addAuthKey('challenge-7', publicKey, signature, { forUser: 'alice' }),
};
const authKeyRevoke: NamedCase = {
  name: 'admin-auth-key-revoke',
  covers: ['root:revoke_auth_key'],
  request: () => revokeAuthKey('key_7', { forUser: 'alice' }),
};
const status: NamedCase = {
  name: 'admin-status',
  covers: ['root:status'],
  request: () => adminBuilders.operatorStatus(),
};
const getRecord: NamedCase = {
  name: 'admin-get-record',
  covers: ['root:get_record'],
  request: () => adminBuilders.getRecord('app', 'main', 'users', new Uint8Array(16).fill(7)),
};
const scramUser: NamedCase = {
  name: 'admin-create-scram-user',
  covers: ['root:create_scram_user'],
  request: () => {
    const name = 'named_user';
    const password = 'not-a-real-secret';
    const roles = ['reader'];
    const canonical = canonicalDbRequest({ op: 'create_scram_user', name, password, roles });
    return { op: 'create_scram_user', name, password, roles, hmac: signer.hmacTagHex(canonical) };
  },
};
const superuser: NamedCase = {
  name: 'admin-set-superuser',
  covers: ['root:set_superuser'],
  request: () => adminBuilders.setSuperuser(signer, 'alice', true),
};
const replicator: NamedCase = {
  name: 'admin-set-replicator',
  covers: ['root:set_replicator'],
  request: () => adminBuilders.setReplicator(signer, 'replica', true),
};
const logout: NamedCase = {
  name: 'admin-logout',
  covers: ['root:logout'],
  request: () => adminBuilders.logout(true),
};
const kickSessions: NamedCase = {
  name: 'admin-kick-sessions',
  covers: ['root:kick_sessions'],
  request: () => adminBuilders.kickSessions(signer, 'former_user', 19),
};

/** Replication profiles, publications, subscriptions and journal holds. */
const replication: NamedCase = {
  name: 'admin-replication',
  covers: [
    'op:create_replication_profile', 'op:drop_replication_profile',
    'op:create_publication', 'op:drop_publication', 'op:create_subscription',
    'op:drop_subscription', 'op:alter_subscription', 'op:list_publications',
    'op:list_subscriptions', 'op:replication_status', 'op:list_journal_holds',
    'op:cancel_journal_hold',
  ],
  dictionary: 'empty',
  request: () => a({
    create_replication_profile: replicationProfile('edge', [
      replStream(replScope('app', { repo: 'main' }), 'pull', 'read_only'),
    ]),
    drop_replication_profile: dropReplicationProfile(signer, 'old_edge'),
    create_publication: publication('app_main', [replScope('app', { repo: 'main' })]),
    drop_publication: dropPublication(signer, 'old_publication'),
    create_subscription: subscription('edge_1', {
      upstream: 'leader://node-1', publication: 'app_main', profile: 'edge', paused: true,
    }),
    drop_subscription: dropSubscription(signer, 'edge_old', { confirmQuarantine: true }),
    alter_subscription: alterSubscription('edge_1', 'resume'),
    list_publications: listPublications(),
    list_subscriptions: listSubscriptions(),
    replication_status: replicationStatus(),
    list_journal_holds: listJournalHolds('main'),
    cancel_journal_hold: cancelJournalHold('main', 'hold-7'),
  }),
};

/** Backup/export controls, activity and shape-stat operator requests. */
const operatorAndJobs: NamedCase = {
  name: 'admin-operator-activity-shapes',
  covers: [
    'op:start_backup', 'op:backup_status', 'op:cancel_backup',
    'op:list_activity', 'op:start_export', 'op:export_status', 'op:cancel_export',
    'op:cancel_request', 'op:cancel_tx', 'op:cancel_cursor_admin',
    'op:list_shape_stats', 'op:reset_shape_stats',
  ],
  dictionary: 'empty',
  request: () => a({
    start_backup: startBackup('backup-root'),
    backup_status: backupStatus(),
    cancel_backup: cancelBackup(),
    list_activity: listActivity({ scope: 'all', kind: 'requests', limit: 20, continuation: 'page-2' }),
    start_export: startExport('app', { repo: 'main', table: 'users', includeArtifacts: true }),
    export_status: exportStatus(),
    cancel_export: cancelExport(),
    cancel_request: cancelRequest(77),
    cancel_tx: cancelTx(8),
    cancel_cursor_admin: cancelCursorAdmin(12),
    list_shape_stats: listShapeStats({ repo: 'main', limit: 10 }),
    reset_shape_stats: resetShapeStats('main'),
  }),
};

/** All three SchemaMigrationAdminOp payload variants under BatchOp::ApplicationSchema. */
const migrationTarget = { database_identity: '1111111111111111' };
const migrationPredecessor = { ordinal: 0, checksum: Array<number>(32).fill(0) };
const migrationSubmission = {
  metadata: { id: '2222222222222222', ordinal: 1, display_name: 'named vector', canonical_version: 1 as const },
  operations: [],
  checksum: Array<number>(32).fill(1),
};
const migrations: NamedCase = {
  name: 'admin-application-schema-operations',
  covers: ['op:application_schema'],
  dictionary: 'empty',
  request: () => a({
    migration_status: applicationSchemaStatus(migrationTarget),
    migration_plan: applicationSchemaPlan(migrationTarget, migrationPredecessor, [migrationSubmission]),
    migration_apply: applyApplicationSchemaMigration(migrationTarget, migrationPredecessor, 0, migrationSubmission),
  }),
};

export const admin: readonly NamedCase[] = [
  accessControl,
  authKeyList,
  authKeyEnrollment,
  authKeyAdd,
  authKeyRevoke,
  scramUser,
  status,
  getRecord,
  superuser,
  replicator,
  logout,
  kickSessions,
  replication,
  operatorAndJobs,
  migrations,
];
