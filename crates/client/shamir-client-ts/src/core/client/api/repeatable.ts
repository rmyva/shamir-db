/**
 * Which requests may be repeated after a lost reply, and what a refused one may
 * have left. Everything not listed is a write: without a reply its outcome is
 * unknown, and it is never marked retryable.
 *
 * PLATFORM-AGNOSTIC.
 */

import { UNKNOWN_OUTCOME_CODES, type FaultClientAction } from '../../support/errors.js';
import { BATCH_OP_VARIANTS } from '../../support/wire-dict/adapters/c4m/batch-op.js';

type Rec = Record<string, unknown>;

/** Requests that change nothing. */
const READING_REQUESTS: ReadonlySet<string> = new Set([
  'ping', 'wait_for_visibility', 'status', 'get_record', 'list_auth_keys', 'get_ddl_op_status',
]);

/** Requests that do no more when they are sent twice. Like the next two lists they store nothing. */
const REPEATABLE_REQUESTS: ReadonlySet<string> = new Set([
  'cancel_cursor', 'tx_rollback', 'repl', 'open_rest_session', 'issue_rest_nonces',
]);

/** Requests that open something for the caller, or read on in it. */
const OPENING_REQUESTS: ReadonlySet<string> = new Set([
  'tx_begin', 'create_cursor', 'fetch_next', 'change_password_challenge', 'begin_auth_key_enrollment',
]);

const ENDING_REQUESTS: ReadonlySet<string> = new Set(['logout', 'kick_sessions']);

/** Requests with a challenge that their first attempt consumes. */
export const SPENT_REQUESTS: ReadonlySet<string> = new Set([
  'change_password_verify',
  'add_auth_key',
]);

const READS: ReadonlySet<string> = new Set([
  'from', 'list', 'access_tree', 'describe_function', 'export_function', 'check_function',
  'describe_table', 'describe_repo', 'get_table_schema', 'get_buffer_config', 'list_validators',
  'changes_since', 'list_activity', 'list_shape_stats', 'read_log', 'read_audit', 'server_metrics',
  'backup_status', 'export_status', 'list_publications', 'list_subscriptions', 'replication_status',
  'list_journal_holds', 'interner_dump',
]);

/** They change something, and done twice no more than once. */
const REPEATABLE: ReadonlySet<string> = new Set([
  'interner_touch', 'cancel_request', 'cancel_tx', 'cancel_cursor_admin',
]);

/** Operations on records. A transaction holds them back until its commit. */
const WRITES: ReadonlySet<string> = new Set([
  'insert_into', 'update', 'set', 'delete_from', 'call', 'subscribe', 'unsubscribe',
]);

const MIGRATION = 'application_schema';
const READING_MIGRATIONS: ReadonlySet<string> = new Set([
  'application_schema_plan', 'application_schema_status',
]);

const OP_KEYS: ReadonlySet<string> = new Set(BATCH_OP_VARIANTS.map(([wire]) => wire));

function isDictionaryFenceMarker(value: unknown): boolean {
  return (typeof value === 'number' && Number.isSafeInteger(value) && value >= 0)
    || (typeof value === 'bigint' && value >= 0n);
}

function isRec(value: unknown): value is Rec {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function repeatableBatch(batch: unknown): boolean {
  if (!isRec(batch) || !isRec(batch['queries'])) return false;
  return Object.values(batch['queries']).every((entry) => isRec(entry) && repeatableEntry(entry));
}

function repeatableEntry(entry: Rec): boolean {
  const body = bodyOf(entry);
  if (body !== undefined) return repeatableBatch(body.batch);
  const name = nameOf(entry);
  return name !== undefined && ['reads', 'repeats'].includes(deedOf(name, entry));
}

// ── What a refusal leaves ───────────────────────────────────────────
//
// The rule of `shamir_query_types::batch::refusal` in Rust, which also proves
// each list by the place in the server (`codes.rs`). "Nothing is left" needs a
// proof, "nobody knows" does not. A test of `shamir-query-named` compares the
// lists.

/** Before the first operation of a batch. */
const BEFORE: ReadonlySet<string> = new Set([
  'unsupported_query_version', 'read_only_replica',
  'online_backup_follower_read_only', 'visibility_wait_invalid',
]);

/** The same, unless the batch holds a schema migration, which gives them itself. */
const BEFORE_WITHOUT_MIGRATION: ReadonlySet<string> = new Set([
  'permission_denied', 'hmac_required', 'hmac_mismatch',
]);

/** Before the first operation of a `tx_execute`. */
const BEFORE_IN_TRANSACTION: ReadonlySet<string> = new Set([
  'tx_not_found', 'tx_expired', 'tx_wrong_db', 'tx_wrong_repo', 'tx_rollback_only',
]);

/** Before the commit of an open transaction, except for a missing commit target. */
const BEFORE_COMMIT: ReadonlySet<string> = new Set([
  'unsupported_query_version', 'visibility_wait_invalid', 'read_only_replica', 'tx_rollback_only',
]);

/** Before every operation but a migration, which gives them between its steps. */
const EVERY: ReadonlySet<string> = new Set([
  'access_denied', 'unknown_db', 'schema_migration_in_progress', 'schema_migration_in_doubt',
  'repository_replaced', 'server_busy',
]);

/** Codes that stand before the first change of the operations and requests `of`. */
interface Guard {
  readonly of: readonly string[];
  readonly codes: readonly string[];
}

const GUARDS: readonly Guard[] = [
  {
    of: [
      'create_db', 'create_repo', 'create_table', 'create_index', 'create_subscription', 'create_publication',
      'create_replication_profile',
    ],
    codes: ['exists'],
  },
  {
    of: [
      'drop_user', 'grant_role', 'revoke_role', 'set_table_schema', 'add_schema_rule', 'remove_schema_rule',
      'drop_index', 'alter_subscription', 'cancel_journal_hold', 'set_superuser', 'set_replicator',
      'add_auth_key', 'revoke_auth_key',
    ],
    codes: ['not_found'],
  },
  { of: ['rename_repo', 'cancel_journal_hold'], codes: ['unknown_repo'] },
  { of: ['drop_db', 'drop_repo', 'drop_table', 'drop_function'], codes: ['still_referenced'] },
  { of: ['create_repo'], codes: ['unsupported_operation'] },
  { of: ['drop_user'], codes: ['validation'] },
  {
    of: [
      'create_index', 'drop_index', 'rename_index', 'drop_table', 'set_table_schema', 'add_schema_rule',
      'remove_schema_rule',
    ],
    codes: ['tx_conflict'],
  },
  { of: ['create_index', 'drop_table'], codes: ['replication_destination_bound'] },
  { of: ['drop_table'], codes: ['table_rename_in_progress'] },
  { of: ['drop_index', 'rename_index'], codes: ['cross_family_collision'] },
  {
    of: ['set_table_schema', 'add_schema_rule', 'remove_schema_rule'],
    codes: [
      'validation', 'version_conflict', 'unsupported_operation', 'fk_requires_index', 'unique_requires_index',
    ],
  },
  { of: ['create_table'], codes: ['unsupported_operation', 'fk_requires_index', 'unique_requires_index'] },
  { of: ['chown', 'chgrp', 'add_group_member', 'set_superuser'], codes: ['invalid_owner'] },
  { of: ['set_buffer_config', 'alter_buffer_config'], codes: ['buffer_config_no_effect'] },
  { of: ['alter_subscription'], codes: ['pending_creation_barrier'] },
  {
    of: [
      'create_user', 'drop_user', 'grant_role', 'revoke_role', 'create_scram_user', 'set_superuser',
      'set_replicator', 'change_password_verify', 'add_auth_key', 'revoke_auth_key',
    ],
    codes: ['unsupported_operation'],
  },
  { of: ['create_scram_user', 'create_user'], codes: ['user_exists', 'invalid_username'] },
  { of: ['change_password_verify', 'add_auth_key', 'revoke_auth_key'], codes: ['validation'] },
  { of: ['add_auth_key'], codes: ['conflicting_binding'] },
  {
    of: ['start_backup'],
    codes: ['backup_invalid_destination', 'backup_unavailable', 'backup_already_running'],
  },
  {
    of: ['start_export'],
    codes: [
      'validation', 'unsupported_operation', 'online_export_already_running', 'online_export_unavailable',
      'online_export_scope_unavailable', 'server_shutting_down',
    ],
  },
  { of: ['cancel_export'], codes: ['unsupported_operation', 'online_export_not_found'] },
  {
    of: [MIGRATION],
    codes: [
      'permission_denied', 'hmac_required', 'hmac_mismatch', 'schema_migration_follower_read_only',
      'schema_migration_identity_mismatch', 'schema_migration_predecessor_mismatch',
      'schema_migration_checksum_mismatch',
    ],
  },
];

/** Also given after the operations ran. */
const AFTER: ReadonlySet<string> = new Set(['result_too_large', 'cancelled', 'wal_durability']);

/** Also given when the operations are committed and the subscriptions beside them do not start. */
const ACTIVATION: ReadonlySet<string> = new Set(['unknown_table', 'server_busy']);

const REPEATING_ACTIONS: ReadonlySet<FaultClientAction> = new Set<FaultClientAction>([
  'retry_with_backoff', 'refresh_or_backoff',
]);

/** What one operation does; one that administers commits on its own, in a transaction too. */
type Deed = 'reads' | 'repeats' | 'writes' | 'administers';

type Test = (name: string, deed: Deed) => boolean;

/** The nested body of an entry. */
function bodyOf(entry: Rec): { readonly batch: unknown; readonly loops: boolean } | undefined {
  if ('batch' in entry) return { batch: entry['batch'], loops: false };
  return 'for_each' in entry ? { batch: entry['for_each'], loops: true } : undefined;
}

/** The member that names the operation of an entry. */
function nameOf(entry: Rec): string | undefined {
  // An `update` has a member `set`, too.
  return 'update' in entry ? 'update' : Object.keys(entry).find((key) => OP_KEYS.has(key));
}

function deedOf(name: string, entry: Rec): Deed {
  if (name === MIGRATION) {
    const operation = isRec(entry[MIGRATION]) ? entry[MIGRATION]['operation'] : entry['operation'];
    return READING_MIGRATIONS.has(String(operation)) ? 'reads' : 'administers';
  }
  if (READS.has(name)) return 'reads';
  if (REPEATABLE.has(name)) return 'repeats';
  return WRITES.has(name) ? 'writes' : 'administers';
}

function entriesOf(batch: unknown): Rec[] {
  if (!isRec(batch) || !isRec(batch['queries'])) return [];
  return Object.values(batch['queries']).filter(isRec);
}

/** Whether `test` holds for an operation of `batch` or of a body under it. */
function someOperation(batch: unknown, test: Test): boolean {
  return entriesOf(batch).some((entry) => {
    const body = bodyOf(entry);
    if (body !== undefined) return someOperation(body.batch, test);
    const name = nameOf(entry) ?? '';
    return test(name, deedOf(name, entry));
  });
}

const administers = (batch: unknown): boolean => someOperation(batch, (_, deed) => deed === 'administers');

/** Whether nothing but its subscriptions is more than a read. */
const onlySubscribes = (batch: unknown): boolean =>
  !someOperation(batch, (name, deed) => deed !== 'reads' && name !== 'subscribe');

/**
 * How a request takes effect: `nothing` to leave; `held` back until a commit of
 * its own, or only a subscription, which a refusal ends; as a `whole`; as one
 * operation `alone`; as the `commit` of an open transaction; or in `steps`.
 */
type Reach = 'nothing' | 'held' | 'whole' | 'commit' | 'steps' | { readonly alone: string };

function reachOf(batch: unknown, inTx: boolean): Reach {
  if (!someOperation(batch, (_, deed) => deed !== 'reads')) return 'nothing';
  if (onlySubscribes(batch)) return 'held';
  if (!administers(batch)) {
    if (inTx) return 'held';
    if ((batch as Rec)['transactional'] === true) return 'whole';
  }
  const [only, ...others] = entriesOf(batch);
  if (only === undefined || others.length > 0) return 'steps';
  const body = bodyOf(only);
  if (body !== undefined) return body.loops ? 'steps' : reachOf(body.batch, inTx);
  const name = nameOf(only) ?? '';
  // A function may write more than once.
  if (name === 'call') return 'steps';
  return deedOf(name, only) === 'writes' ? 'whole' : { alone: name };
}

/** Whether `code` is only given before the first operation of `batch`. */
function isBeforeAll(
  batch: unknown,
  inTx: boolean,
  code: string,
  namesOperation: boolean,
  markedDictionaryFence: boolean,
): boolean {
  const has = (operation: string): boolean => someOperation(batch, (name) => name === operation);
  switch (code) {
    case 'unknown_repo_scope':
      // Only the static scope check names the operation it refused.
      return namesOperation;
    case 'schema_migration_in_progress':
    case 'schema_migration_in_doubt':
    case 'unknown_db':
      // Also given in turn to an administrative write and to a function.
      return !administers(batch) && !has(MIGRATION) && !has('call');
    case 'dictionary_mismatch':
      // A function's inner refusal is remapped to `invalid_request` by the
      // server. Only the outer scope fence carries the repo marker; older
      // unmarked refusals keep the legacy preflight rule when no call is present.
      return markedDictionaryFence || !has('call');
    default:
      return BEFORE.has(code)
        || (BEFORE_WITHOUT_MIGRATION.has(code) && !has(MIGRATION))
        || (inTx && BEFORE_IN_TRANSACTION.has(code));
  }
}

function precedes(name: string, code: string): boolean {
  return (name !== MIGRATION && EVERY.has(code))
    || GUARDS.some(({ of, codes }) => of.includes(name) && codes.includes(code));
}

/**
 * Whether something `request` was to store may be there although it was refused
 * with `code`. What only opens, ends or repeats leaves no write behind.
 * `namesOperation`: the refusal names the operation it is about. A marked
 * dictionary mismatch identifies the outer scope fence.
 */
export function mayHaveWritten(
  request: Rec,
  code: string,
  namesOperation = false,
  markedDictionaryFence = false,
): boolean {
  const op = String(request['op']);
  if (isRepeatable(request) || OPENING_REQUESTS.has(op)) return false;
  const inTx = op === 'tx_execute';
  const batch = inTx || op === 'execute' ? request['batch'] : undefined;
  const reach: Reach = batch !== undefined ? reachOf(batch, inTx)
    : op === 'tx_commit' ? 'commit'
      : ENDING_REQUESTS.has(op) ? 'whole'
        : { alone: op };
  const activates = someOperation(batch, (name) => name === 'subscribe') && !onlySubscribes(batch);
  if (reach === 'nothing') return false;
  // Only a marker from the same dictionary-mismatch fault identifies the
  // outer scope fence; an unmarked legacy refusal remains outcome-unknown.
  if (code === 'dictionary_mismatch' && !markedDictionaryFence
    && someOperation(batch, (name) => name === 'call')) return true;
  // A code of a newer server.
  if (code.startsWith('unknown_fault(')) return true;
  // One write is behind it, and all of the request is that write: it is stored.
  if (code === 'write_committed_visibility_pending') {
    return activates || (reach !== 'whole' && reach !== 'commit');
  }
  const isBefore = (): boolean => isBeforeAll(batch, inTx, code, namesOperation, markedDictionaryFence);
  switch (reach) {
    case 'held':
      return false;
    case 'whole':
      return UNKNOWN_OUTCOME_CODES.has(code) || AFTER.has(code) || (activates && ACTIVATION.has(code));
    case 'commit':
      return !BEFORE_COMMIT.has(code);
    case 'steps':
      return !isBefore();
    default:
      return !isBefore() && !precedes(reach.alone, code);
  }
}

/**
 * Whether something of `request` may be there although its transaction was
 * rolled back: administrative writes commit on their own.
 */
export function mayOutliveAbort(request: Rec): boolean {
  return administers(request['batch']);
}

/**
 * A refusal is told what the request may have left: unknown is never retryable,
 * and an operation that spent its challenge cannot be tried again. The shared
 * `request_outcome_rules.json` beside `named_vectors.json` pins this rule. Its
 * transaction-missing case remains unknown because a prior commit reply can be lost.
 */
export function refusedRequest(error: Error, request: object, reply: Rec): Error {
  const { code, clientAction } = error as { code?: unknown; clientAction?: FaultClientAction };
  if (typeof code !== 'string') return error;
  const markedDictionaryFence = code === 'dictionary_mismatch' && isDictionaryFenceMarker(reply['repo']);
  if (markedDictionaryFence) Object.assign(error, { repo: reply['repo'] });
  const unknownOutcome = mayHaveWritten(
    request as Rec,
    code,
    Array.isArray(reply['op_trace']),
    markedDictionaryFence,
  );
  // As it is, such a request is never sent again.
  if (!unknownOutcome && !SPENT_REQUESTS.has(String((request as Rec)['op']))) {
    return Object.assign(error, { unknownOutcome });
  }
  return Object.assign(error, {
    unknownOutcome,
    retryable: false,
    ...(clientAction !== undefined && REPEATING_ACTIONS.has(clientAction) ? { clientAction: undefined } : {}),
  });
}

export function isRepeatable(req: Rec): boolean {
  const op = req['op'];
  if (typeof op !== 'string') return false;
  if (op === 'execute' || op === 'tx_execute') return repeatableBatch(req['batch']);
  return READING_REQUESTS.has(op) || REPEATABLE_REQUESTS.has(op);
}
