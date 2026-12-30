import type { NamedCase } from '../build-row.js';
import { Batch } from '../../../../../../builders/write/batch.js';
import { call } from '../../../../../../builders/write/call.js';
import { subscribe, unsubscribeOp } from '../../../../../../builders/stream/subscribe.js';
import {
  addSchemaRule,
  alterBufferConfig,
  alterFunction,
  bindValidator,
  changesSince,
  checkFunction,
  createDb,
  createFunction,
  createFunctionFolder,
  createIndex,
  createRepo,
  createTable,
  createValidator,
  describeFunction,
  describeRepo,
  describeTable,
  dropDb,
  dropFunction,
  dropIndex,
  dropRepo,
  dropTable,
  dropValidator,
  exportFunction,
  field,
  getBufferConfig,
  getTableSchema,
  internerDump,
  internerTouch,
  listIndexes,
  listTables,
  listDatabases,
  listRepos,
  listUsers,
  listFunctions,
  listValidators_,
  listFunctionFolders,
  listValidators,
  purgeHistory,
  removeSchemaRule,
  renameDb,
  renameFunction,
  renameFunctionFolder,
  renameIndex,
  renameRepo,
  renameTable,
  renameValidator,
  setBufferConfig,
  setRetention,
  setTableSchema,
  unbindValidator,
} from '../../../../../../builders/ddl/index.js';
import { alterRepo } from '../../../../../../builders/admin/repo-admin/index.js';
import { execute as a } from '../../fixtures.js';

/** Stable test-only signer: deterministic and derived from the canonical input. */
const signer = {
  hmacTagHex: (canonical: Uint8Array) => {
    let hash = 0x811c9dc5;
    for (const byte of canonical) hash = Math.imul(hash ^ byte, 0x01000193) >>> 0;
    return hash.toString(16).padStart(8, '0').repeat(8);
  },
};

/** DDL/index/schema/repository variants and each generated ListOp arm. */
const catalogAndSchema: NamedCase = {
  name: 'ddl-catalog-index-schema',
  covers: [
    'op:create_db', 'op:drop_db', 'op:create_repo', 'op:drop_repo',
    'op:rename_repo', 'op:alter_repo', 'op:rename_db',
    'op:create_table', 'op:drop_table', 'op:rename_table',
    'op:create_index', 'op:drop_index', 'op:rename_index',
    'op:set_buffer_config', 'op:get_buffer_config', 'op:alter_buffer_config',
    'op:list', 'op:set_table_schema', 'op:add_schema_rule',
    'op:remove_schema_rule', 'op:get_table_schema', 'op:describe_table',
    'op:describe_repo',
    'list:databases', 'list:repos', 'list:tables', 'list:indexes', 'list:users',
    'list:functions', 'list:validators', 'list:function_folders',
  ],
  dictionary: 'full',
  request: () => a({
    create_db: createDb('archive', { if_not_exists: true }),
    drop_db: dropDb(signer, 'retired', { if_exists: true }),
    create_repo: createRepo('staging', { engine: 'mem', tables: ['users'] }),
    drop_repo: dropRepo(signer, 'app', 'retired', { if_exists: true }),
    rename_repo: renameRepo('staging', 'preview'),
    alter_repo: alterRepo('main', { wal_commit: 'synced' }),
    rename_db: renameDb('archive', 'archive_v2'),
    create_table: createTable('users', {
      repo: 'main',
      if_not_exists: true,
      schema: [field(['email']).string().required().maxLen(255).build()],
    }),
    drop_table: dropTable(signer, 'app', 'main', 'retired_users', { if_exists: true }),
    rename_table: renameTable('users', 'people', { repo: 'main' }),
    create_index: createIndex('by_email', 'users', [['email']], { unique: true }),
    drop_index: dropIndex(signer, 'app', 'main', 'users', 'by_old_email', { if_exists: true }),
    rename_index: renameIndex('users', 'by_email', 'email_lookup', { repo: 'main' }),
    set_buffer_config: setBufferConfig('users', { max_bytes: 4096, max_entries: 32 }),
    get_buffer_config: getBufferConfig('users'),
    alter_buffer_config: alterBufferConfig('users', { max_entries: 64, ttl_ms: null }),
    list_indexes: listIndexes('users'),
    list_tables: listTables(),
    list_databases: listDatabases(),
    list_repos: listRepos(),
    list_users: listUsers(),
    list_functions: listFunctions({ folder: 'reports' }),
    list_validators_enum: listValidators_(),
    list_function_folders: listFunctionFolders({ parent: 'reports' }),
    set_table_schema: setTableSchema('users', [field(['email']).string().required().build()], {
      expectedVersion: 3,
    }),
    add_schema_rule: addSchemaRule('users', field(['age']).int().min(0).build()),
    remove_schema_rule: removeSchemaRule('users', ['nickname']),
    get_table_schema: getTableSchema('users'),
    describe_table: describeTable('users'),
    describe_repo: describeRepo('main'),
  }),
};

/** Stored functions, validators and function-folder BatchOp variants. */
const functionsAndValidators: NamedCase = {
  name: 'ddl-functions-validators-folders',
  covers: [
    'op:create_function', 'op:drop_function', 'op:rename_function',
    'op:describe_function', 'op:export_function', 'op:check_function',
    'op:alter_function', 'op:create_validator', 'op:drop_validator',
    'op:rename_validator', 'op:bind_validator', 'op:unbind_validator',
    'op:list_validators', 'op:create_function_folder', 'op:rename_function_folder',
  ],
  dictionary: 'full',
  request: () => a({
    create_function: createFunction('normalize_email', { source: 'return value', lang: 'shamir' }),
    drop_function: dropFunction('old_function', { signer, if_exists: true }),
    rename_function: renameFunction('old_function', 'new_function'),
    describe_function: describeFunction('normalize_email'),
    export_function: exportFunction('normalize_email'),
    check_function: checkFunction({ source: 'return value', lang: 'shamir' }),
    alter_function: alterFunction('normalize_email', 'now'),
    create_validator: createValidator('validate_user', { source: 'return true', lang: 'shamir' }),
    drop_validator: dropValidator('old_validator', { signer, if_exists: true }),
    rename_validator: renameValidator('old_validator', 'new_validator'),
    bind_validator: bindValidator('validate_user', 'users', ['insert', 'update'], 10, { db: 'app' }),
    unbind_validator: unbindValidator('validate_user', { db: 'app', table: 'users' }),
    list_validators: listValidators('users', { db: 'app' }),
    create_function_folder: createFunctionFolder(['reports', 'daily']),
    rename_function_folder: renameFunctionFolder(['reports', 'daily'], ['reports', 'archive']),
  }),
};

/** Interner/history and compositional stream/batch variants. */
const historyAndBatch: NamedCase = {
  name: 'ddl-history-batch-stream',
  covers: [
    'op:interner_dump', 'op:interner_touch', 'op:purge_history',
    'op:set_retention', 'op:changes_since', 'op:call', 'op:batch',
    'op:for_each', 'op:subscribe', 'op:unsubscribe',
  ],
  dictionary: 'full',
  request: () => a({
    interner_dump: internerDump({ repo: 'main', since: 2 }),
    interner_touch: internerTouch(['email', 'age']),
    purge_history: purgeHistory(signer, 'app', 'users', { older_than_age: { age_secs: 3600 } }),
    set_retention: setRetention(signer, 'app', 'users', { max_count: 20 }),
    changes_since: changesSince(7, { repo: 'main', limit: 25 }),
    call: call('normalize_email', ['ADA@example.test']),
    nested: Batch.create().subBatch('inner', Batch.create().add('invoke', call('normalize_email'))).build().queries.inner!,
    loop: Batch.create().forEach('each', [1, 2], 'row', Batch.create().add('invoke', call('normalize_email'))).build().queries.each!,
    subscribe: subscribe({ store: 'main', table: 'users', on: ['put'], deliver: 'keys' }, { initial: true }),
    unsubscribe: unsubscribeOp(9),
  }),
};

export const ddl: readonly NamedCase[] = [catalogAndSchema, functionsAndValidators, historyAndBatch];
