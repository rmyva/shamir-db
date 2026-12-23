/**
 * Public shape of engine-generated admin results. A map payload arrives as a
 * nameless array in declaration order (`admin_payload_record`, execute/core/
 * helpers.rs); typed replies arrive as `{typedReply: id, ...}`. Both are named
 * as the server's records spell them.
 *
 * PLATFORM-AGNOSTIC.
 */

import { ShamirDbError } from '../../errors.js';

type Rec = Record<string, unknown>;

/**
 * Op -> the member lists its handlers emit, told apart by arity. Mirrors
 * `ADMIN_REPLY_MEMBERS` of the Rust wire types, pinned by a shared vector.
 */
export const ADMIN_MEMBERS: Readonly<Record<string, readonly (readonly string[])[]>> = {
  create_db: [['created', 'existed', 'db']],
  drop_db: [['dropped', 'existed']],
  rename_db: [['renamed_db', 'to']],
  create_repo: [['created_repo', 'created', 'existed']],
  drop_repo: [['dropped_repo', 'existed']],
  rename_repo: [['renamed_repo', 'to']],
  create_table: [['created_table', 'repo', 'created', 'existed']],
  drop_table: [['dropped_table', 'existed']],
  rename_table: [['renamed_table', 'to', 'repo']],
  create_index: [
    ['created_index', 'table', 'index_type'],
    ['created_index', 'table', 'unique', 'sorted'],
    // `if_not_exists` on an index that is already there.
    ['created_index', 'table', 'repo', 'created', 'existed'],
  ],
  drop_index: [['dropped_index', 'existed']],
  rename_index: [['renamed_index', 'existed'], ['renamed_index', 'to', 'table', 'repo', 'existed']],
  create_user: [['created_user']],
  drop_user: [['dropped_user', 'existed']],
  grant_role: [['granted_role', 'user']],
  revoke_role: [['revoked_role', 'user']],
  create_group: [['created_group', 'group_id']],
  drop_group: [['dropped_group_id', 'existed']],
  rename_group: [['renamed_group', 'to']],
  add_group_member: [['added_to_group', 'user']],
  remove_group_member: [['removed_from_group', 'user']],
  create_validator: [['created_validator', 'id']],
  drop_validator: [['dropped_validator', 'existed']],
  rename_validator: [['renamed_validator', 'to']],
  bind_validator: [['bound_validator', 'table']],
  unbind_validator: [['unbound_validator', 'table', 'existed']],
  create_function: [['created_function']],
  drop_function: [['dropped_function', 'existed']],
  rename_function: [['renamed_function', 'to']],
  create_function_folder: [['created_function_folder', 'created']],
  rename_function_folder: [['renamed_function_folder', 'to']],
  alter_function: [['altered_function', 'optimize']],
  export_function: [['wasm', 'source', 'hash']],
  check_function: [['ok', 'size', 'abi', 'origin', 'hash', 'functions', 'imports', 'exports']],
  start_migration: [['migration_id', 'phase', 'table', 'src_repo', 'dst_repo', 'dst_engine']],
  commit_migration: [['migration_id', 'phase', 'tail_drained', 'src_records', 'dst_records', 'records_copied']],
  rollback_migration: [['migration_id', 'phase']],
  migration_status: [[
    'migration_id', 'phase', 'table', 'src_repo', 'dst_repo', 'dst_engine',
    'snapshot_lsn', 'last_lsn_applied', 'records_copied', 'shadow_lag',
  ]],
  create_replication_profile: [['created_replication_profile']],
  drop_replication_profile: [['dropped_replication_profile', 'existed']],
  create_publication: [['created_publication']],
  drop_publication: [['dropped_publication', 'existed']],
  create_subscription: [['created_subscription']],
  drop_subscription: [['dropped_subscription', 'existed']],
  alter_subscription: [['altered_subscription']],
  set_retention: [['set_retention', 'repo', 'ok']],
  purge_history: [['purge_history', 'repo', 'purged']],
  list_journal_holds: [['repo', 'journal_holds']],
  cancel_journal_hold: [['cancel_journal_hold', 'repo', 'ok']],
};

/** The members of one row of `list_journal_holds`, itself a nameless array. */
export const HOLD_MEMBERS = ['id', 'account', 'follower_id', 'node_id', 'floor', 'expires_in_secs'] as const;

export const LIST_MEMBERS: Readonly<Record<string, readonly string[]>> = {
  databases: ['databases'],
  repos: ['repos'],
  tables: ['tables', 'repo'],
};

function membersFor(op: string, request: Rec, values: readonly unknown[]): readonly string[] | undefined {
  if (op === 'list') return LIST_MEMBERS[String(request['list'])];
  return ADMIN_MEMBERS[op]?.find((members) => members.length === values.length);
}

/** Name the members of one admin array; `undefined` when `op` is not admin. */
export function adminRecord(op: string, request: Rec, values: readonly unknown[]): Rec | undefined {
  const members = membersFor(op, request, values);
  if (members === undefined) {
    if (op !== 'list' && ADMIN_MEMBERS[op] === undefined) return undefined;
    throw new ShamirDbError('decode', `admin reply of "${op}" has an unexpected arity ${values.length}`);
  }
  const named = Object.fromEntries(members.map((member, i) => [member, values[i]]));
  if (op === 'list_journal_holds') {
    named['journal_holds'] = (named['journal_holds'] as unknown[][])
      .map((row) => Object.fromEntries(HOLD_MEMBERS.map((member, i) => [member, row[i]])));
  }
  return named;
}

const DIRECTORY_REPLY = 26;

/** The public members of a user's `interner_dump` / `interner_touch`, kept
 * beside the raw receipt members the dictionary transport reads. */
function dictionaryRecord(record: Rec, request: Rec): Rec {
  const payload = record['3'] as unknown[];
  if (Number(record['0']) === 60) {
    return { ...record, interner_dump: request['interner_dump'], epoch: record['2'], entries: payload };
  }
  const names = (request['names'] ?? []) as unknown[];
  return {
    ...record,
    interner_touch: request['interner_touch'],
    epoch: record['2'],
    mappings: payload.map((id, i) => [names[i], id]),
  };
}

/** Ops whose reply names its table after the op; a receipt calls it `table`. */
const TABLE_OPS = [
  'describe_table', 'get_table_schema', 'set_table_schema', 'add_schema_rule', 'remove_schema_rule',
  'set_buffer_config', 'alter_buffer_config',
] as const;

function underOpName(body: Rec, request: Rec): Rec {
  const op = TABLE_OPS.find((name) => request[name] !== undefined);
  if (op === undefined) return body;
  const { table, ...rest } = body;
  return { [op]: table ?? request[op], ...rest };
}

/** The named form of a typed reply; ids with their own consumer stay typed. */
export function typedRecord(record: Rec, request: Rec): Rec {
  const { typedReply: id, ...body } = record;
  switch (id) {
    case 11:
    case 12:
    case 27:
      return body;
    case 25:
      return underOpName(body, request);
    case 13:
      return { indexes: body['indexes'], table: request['table'], repo: request['repo'] ?? 'main' };
    case 15:
      return body['payload'] as Rec;
    case 16:
      if (body['op_kind'] === 'access_tree') return { access_tree: body['payload'] };
      {
        const { resource, ...rest } = body['payload'] as Rec;
        return { [String(body['op_kind'])]: resource, ...rest };
      }
    case 17:
      return body['payload'] as Rec;
    case 18: {
      const { schemaTag: _tag, ...rest } = body;
      const present = Object.entries(rest).filter(([, value]) => value !== null);
      return underOpName(Object.fromEntries(present), request);
    }
    case 20: {
      const { op_kind: _kind, ...rest } = body;
      return underOpName(rest, request);
    }
    case 21:
      return dictionaryRecord(record, request);
    case DIRECTORY_REPLY:
      return { [String(body['target'])]: body['entries'] };
    default:
      return record;
  }
}
