/** Databases, repositories, tables, indexes, schemas, functions, validators, history. */

import { alterRepo, createRepo, describeRepo } from '../../../../../builders/admin/repo-admin/index.js';
import {
  addSchemaRule, alterBufferConfig, alterFunction, bindValidator, changesSince, checkFunction, createDb,
  createFunction, createFunctionFolder, createIndex, createTable, createValidator, currentOnly, describeFunction,
  describeTable, dropDb, dropFunction, dropIndex, dropRepo, dropTable, dropValidator, exportFunction, field, ftsIndex,
  functionalIndex, getBufferConfig, getTableSchema, internerDump, internerTouch, listDatabases, listFunctionFolders,
  listFunctions, listIndexes, listRepos, listTables, listUsers, listValidators, listValidators_, olderThan,
  olderThanAge, purgeHistory, removeSchemaRule, renameDb, renameFunction, renameFunctionFolder, renameIndex,
  renameRepo, renameTable, renameValidator, setBufferConfig, setRetention, setTableSchema, sortedWithIncludeIndex,
  unbindValidator, vectorIndex,
} from '../../../../../builders/ddl/index.js';
import { filter } from '../../../../../builders/read/filter.js';
import type { NamedCase } from '../build-row.js';
import { bytes, operation, RECORD_ID, signer } from '../support/requests.js';

const catalogue: readonly NamedCase[] = [
  operation('create_db', () => createDb('archive', { if_not_exists: true })),
  operation('drop_db', () => dropDb(signer, 'archive', { cascade: true, if_exists: true })),
  operation('rename_db', () => renameDb('archive', 'old')),
  operation('create_repo', () => createRepo('staging', {
    engine: 'mem',
    path: 'data/staging',
    tables: ['users', 'orders'],
    if_not_exists: true,
    durability: {
      wal_commit: 'synced',
      wal_retention_max_bytes: 4096,
      on_wal_retention_exceeded: 'declare_gap',
      replication_serve: 'completed_reseed',
    },
  }), { covers: ['WalCommitTier:synced', 'RetentionOverflow:declare_gap', 'ReplicationServe:completed_reseed'] }),
  operation('create_repo', () => createRepo('staging'), { name: 'create_repo with the defaults' }),
  operation('drop_repo', () => dropRepo(signer, 'app', 'staging', { if_exists: true })),
  operation('rename_repo', () => renameRepo('staging', 'preview')),
  operation('alter_repo', () => alterRepo('main', {
    wal_commit: 'buffered',
    on_wal_retention_exceeded: 'refuse_writes',
    replication_serve: 'durable',
    changelog_retention_max_age_secs: 3600,
    changelog_retention_max_bytes: 1n << 63n,
  }), { covers: ['WalCommitTier:buffered', 'RetentionOverflow:refuse_writes', 'ReplicationServe:durable'] }),
  operation('describe_repo', () => describeRepo('main')),
  operation('create_table', () => createTable('users', {
    if_not_exists: true,
    retention: { max_count: 10 },
    schema: [field(['email']).string().required().maxLen(255).build()],
  })),
  operation('create_table', () => createTable('users', { repo: 'second' }), { name: 'create_table without a schema' }),
  operation('drop_table', () => dropTable(signer, 'app', 'second', 'users', { cascade: true })),
  operation('rename_table', () => renameTable('users', 'people', { repo: 'main' })),
  operation('rename_table', () => renameTable('users', 'people'), { name: 'rename_table without a repository' }),
  operation('describe_table', () => describeTable('users')),
  operation('set_buffer_config', () => setBufferConfig('users', { max_bytes: 4096, max_entries: 32, ttl_ms: 1000 })),
  operation('get_buffer_config', () => getBufferConfig('users')),
  // An explicit null clears the limit, one left out stays.
  operation('alter_buffer_config', () => alterBufferConfig('users', { max_entries: 64, ttl_ms: null })),
  operation('alter_buffer_config', () => alterBufferConfig('users', { max_bytes: 8192 }), {
    name: 'alter_buffer_config of one member',
  }),
];

const lists: readonly NamedCase[] = [
  operation('list', listDatabases, { name: 'list_databases', covers: ['ListOp:databases'] }),
  operation('list', listRepos, { name: 'list_repos', covers: ['ListOp:repos'] }),
  operation('list', () => listTables({ repo: 'second' }), { name: 'list_tables', covers: ['ListOp:tables'] }),
  operation('list', () => listIndexes('users'), { name: 'list_indexes', covers: ['ListOp:indexes'] }),
  operation('list', listUsers, { name: 'list_users', covers: ['ListOp:users'] }),
  operation('list', () => listFunctions({ folder: 'reports' }), {
    name: 'list_functions', covers: ['ListOp:functions'],
  }),
  operation('list', () => listFunctions(), { name: 'list_functions of every folder' }),
  operation('list', listValidators_, { name: 'list_validators of the server', covers: ['ListOp:validators'] }),
  operation('list', () => listFunctionFolders({ parent: 'reports' }), {
    name: 'list_function_folders', covers: ['ListOp:function_folders'],
  }),
];

const indexes: readonly NamedCase[] = [
  operation('create_index', () => createIndex('by_city', 'users', [['address', 'city'], ['email']], { unique: true })),
  operation('create_index', () => functionalIndex('by_total', 'orders', ['total'], 'mod', {
    args: [7, 1.5, 'x', null, true],
    repo: 'second',
    if_not_exists: true,
  }), { name: 'create_index on a function' }),
  operation('create_index', () => vectorIndex('by_embedding', 'notes', ['embedding'], 3, 'cosine', 'sq8'), {
    name: 'create_index for vectors',
  }),
  operation('create_index', () => ftsIndex('by_body', 'notes', ['body'], 'unicode', { language: 'english' }), {
    name: 'create_index for words',
  }),
  operation('create_index', () => sortedWithIncludeIndex('by_age', 'users', ['age'], [['name'], ['address', 'city']]), {
    name: 'create_index with more fields',
  }),
  operation('drop_index', () => dropIndex(signer, 'app', 'main', 'users', 'by_city', {
    if_exists: true, requestId: RECORD_ID,
  })),
  operation('rename_index', () => renameIndex('users', 'by_city', 'city', {
    repo: 'main', if_exists: true, requestId: RECORD_ID,
  })),
];

const schemas: readonly NamedCase[] = [
  operation('set_table_schema', () => setTableSchema('users', [
    field(['email']).string().required().minLen(3).build(),
    field(['tags']).list().arrayOf('string').len(3).scalar('text/known').build(),
  ], { expectedVersion: 3 })),
  operation('add_schema_rule', () => addSchemaRule('users', field(['address', 'zip'])
    .int()
    .nullable()
    .unsigned()
    .min(0)
    .max(99999.5)
    .oneOf([1, 'x', { city: 'Z' }])
    .default(7)
    .format('email')
    .compare(['total'], '>=')
    .foreignKey('cities', 'id', { onDelete: 'cascade', onUpdate: 'set_null' })
    .unique()
    .autoNowAdd()
    .build()), { covers: ['NumDto:Int', 'NumDto:F64', 'FkAction:cascade', 'FkAction:set_null'] }),
  operation('add_schema_rule', () => addSchemaRule('users', field(['created_at'])
    .int()
    .default(filter.fn('NOW'))
    .autoNow()
    .foreignKey('days', 'id')
    .build()), { name: 'add_schema_rule with a computed default', covers: ['FkAction:restrict'] }),
  operation('add_schema_rule', () => addSchemaRule('users', field(['score']).any().nullable().default(null).build()), {
    name: 'add_schema_rule with the default null',
    covers: ['FilterValue:Null'],
  }),
  operation('add_schema_rule', () => addSchemaRule('users', field(['total'])
    .any()
    .foreignKey('totals', 'id', { onDelete: 'no_action' })
    .build()), { name: 'add_schema_rule without an action', covers: ['FkAction:no_action'] }),
  operation('remove_schema_rule', () => removeSchemaRule('users', ['address', 'city'], { repo: 'second' })),
  operation('get_table_schema', () => getTableSchema('users')),
];

const code: readonly NamedCase[] = [
  operation('create_function', () => createFunction('text/slug', {
    source: 'return 1',
    lang: 'shamir',
    optimize: 'now',
    replace: true,
    visibility: 'public',
    security: 'definer',
    secret_grants: ['key'],
    net_grants: ['example.com'],
    signer,
  })),
  operation('create_function', () => createFunction('text/slug', { wasm: 'AGFzbQ==', lang: 'wasm' }), {
    name: 'create_function from a module',
  }),
  operation('drop_function', () => dropFunction('text/slug', { if_exists: true, signer })),
  operation('rename_function', () => renameFunction('text/slug', 'text/slug2')),
  operation('describe_function', () => describeFunction('text/slug')),
  operation('export_function', () => exportFunction('text/slug')),
  operation('check_function', () => checkFunction({ source: 'return 1', lang: 'shamir', optimize: 'auto' })),
  operation('alter_function', () => alterFunction('text/slug', 'never')),
  operation('create_function_folder', () => createFunctionFolder(['reports', 'daily'])),
  operation('rename_function_folder', () => renameFunctionFolder(['reports', 'daily'], ['reports', 'old'])),
  operation('create_validator', () => createValidator('check', {
    source: 'return true', lang: 'shamir', replace: true, signer,
  })),
  operation('drop_validator', () => dropValidator('check', { if_exists: true, signer })),
  operation('rename_validator', () => renameValidator('check', 'check2')),
  operation('bind_validator', () => bindValidator('check', 'users', ['insert', 'update', 'upsert', 'delete'], 1600, {
    db: 'app',
  }), { covers: ['WriteOp:insert', 'WriteOp:update', 'WriteOp:upsert', 'WriteOp:delete'] }),
  operation('unbind_validator', () => unbindValidator('check', { db: 'app', table: 'users' })),
  operation('list_validators', () => listValidators('users', { db: 'app' })),
];

const history: readonly NamedCase[] = [
  operation('interner_dump', () => internerDump({ repo: 'main', since: 2, incarnation: bytes(16) })),
  operation('interner_dump', () => internerDump(), { name: 'interner_dump of everything' }),
  operation('interner_touch', () => internerTouch(['age'], { incarnation: bytes(16) })),
  operation('purge_history', () => purgeHistory(signer, 'app', 'users', olderThanAge(3600)), {
    covers: ['PurgeScope:older_than_age'],
  }),
  operation('purge_history', () => purgeHistory(signer, 'app', 'users', olderThan(1_700_000_000_000)), {
    name: 'purge_history before a time', covers: ['PurgeScope:older_than'],
  }),
  operation('set_retention', () => setRetention(signer, 'app', 'users', {
    max_age_secs: (1n << 53n) + 1n, min_count: 1,
  })),
  operation('set_retention', () => setRetention(signer, 'app', 'users', currentOnly()), {
    name: 'set_retention to the present only',
  }),
  operation('changes_since', () => changesSince(7, { limit: 25, incarnations: true })),
  operation('changes_since', () => changesSince((1n << 64n) - 1n), { name: 'changes_since the last version' }),
];

export const ddl: readonly NamedCase[] = [...catalogue, ...lists, ...indexes, ...schemas, ...code, ...history];
