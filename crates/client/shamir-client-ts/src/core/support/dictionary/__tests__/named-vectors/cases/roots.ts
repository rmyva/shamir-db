/** Every request beside `execute`, which the other files are full of. */

import {
  getRecord, kickSessions, logout, operatorStatus, setReplicator, setSuperuser,
} from '../../../../../builders/admin/admin.js';
import {
  addAuthKey, beginAuthKeyEnrollment, listAuthKeys, revokeAuthKey,
} from '../../../../../builders/admin/auth-key/wire.js';
import { cancelCursor, createCursor, fetchNext } from '../../../../../builders/read/cursor.js';
import { filter } from '../../../../../builders/read/filter.js';
import { Query } from '../../../../../builders/read/query.js';
import { replHello, replPull } from '../../../../../builders/stream/replication.js';
import { Batch } from '../../../../../builders/write/batch.js';
import { insert } from '../../../../../builders/write/write.js';
import { createScramUser, getDdlOpStatus } from '../../../../../client/api/internals.js';
import { CURRENT_QUERY_LANG_VERSION } from '../../../../../protocol/scram.js';
import type { IsolationLevel } from '../../../../../types/write/batch.js';
import { commitTransaction } from '../../../../../visibility/commit.js';
import { waitForVisibility } from '../../../../../visibility/wait.js';
import type { NamedCase } from '../build-row.js';
import { alone, bytes, sentBy, signer, TAG } from '../support/requests.js';

const query_version = CURRENT_QUERY_LANG_VERSION;

interface More {
  readonly name?: string;
  readonly covers?: readonly string[];
}

/** A case of the request `op`. */
function root(op: string, request: NamedCase['request'], { name = op, covers = [] }: More = {}): NamedCase {
  return { name, covers: [`DbRequest:${op}`, ...covers], request };
}

/** No builder makes this one: it is the object of `numeric/executor.ts`. */
const begin = (isolation?: IsolationLevel): object => ({
  op: 'tx_begin', query_version, db: 'app', repo: 'main', ...(isolation === undefined ? {} : { isolation }),
});

const transactions: readonly NamedCase[] = [
  root('tx_begin', () => begin()),
  ...(['snapshot', 'serializable', 'pessimistic'] as const).map((isolation) => root('tx_begin', () => begin(isolation), {
    name: `tx_begin ${isolation}`, covers: [`IsolationLevel:${isolation}`],
  })),
  root('tx_execute', () => ({
    op: 'tx_execute',
    query_version,
    db: 'app',
    tx_handle: (1n << 64n) - 1n,
    batch: Batch.create().add('a', insert('users', { age: 37 })).build(),
  })),
  root('tx_commit', () => sentBy((send) => commitTransaction(send, 'app', 41n))),
  root('tx_commit', () => sentBy((send) => commitTransaction(send, 'app', 41n, { mode: 'strict' })), {
    name: 'tx_commit strict', covers: ['VisibilityWait:strict'],
  }),
  root('tx_commit', () => sentBy((send) => commitTransaction(send, 'app', 41n, { mode: 'bounded', timeout_ms: 250 })), {
    name: 'tx_commit bounded', covers: ['VisibilityWait:bounded'],
  }),
  root('tx_rollback', () => ({ op: 'tx_rollback', db: 'app', tx_handle: 41n })),
  root('wait_for_visibility', () => sentBy((send) =>
    waitForVisibility(send, 'app', 'main', (1n << 53n) + 1n, { mode: 'bounded', timeout_ms: 250 }))),
];

const reads: readonly NamedCase[] = [
  root('execute', () => alone(Query.from('users').build())),
  root('create_cursor', () => createCursor('app', Query.from('users').where(filter.eq('age', 37)), 25)),
  root('create_cursor', () => createCursor('app', Query.withRepo('second', 'users'), 25), {
    name: 'create_cursor in another repository',
  }),
  {
    ...root('create_cursor', () => createCursor('app', Query.from('users').where(filter.eq('never', 7)), 25), {
      name: 'create_cursor with an unknown name',
    }),
    dictionary: 'empty',
  },
  root('fetch_next', () => fetchNext(17n, 25)),
  root('fetch_next', () => fetchNext(17n), { name: 'fetch_next of the same size' }),
  root('cancel_cursor', () => cancelCursor(17n)),
  root('get_record', () => getRecord('app', 'second', 'users', bytes(16))),
];

/** The objects without a builder are those `ShamirClient` sends itself. */
const sessions: readonly NamedCase[] = [
  root('ping', () => ({ op: 'ping' })),
  root('status', operatorStatus),
  root('get_ddl_op_status', () => sentBy((send) => getDdlOpStatus('app', 'main', 'users', 'op-1', send))),
  root('logout', () => logout()),
  root('logout', () => logout(true), { name: 'logout everywhere' }),
  root('kick_sessions', () => kickSessions(signer, 'alice', 19)),
  // The member is always written: null ends every session of the user.
  root('kick_sessions', () => kickSessions(signer, 'alice'), { name: 'kick_sessions all' }),
  root('open_rest_session', () => ({ op: 'open_rest_session', authority: 'db.example.com:8443' })),
  root('issue_rest_nonces', () => ({ op: 'issue_rest_nonces', count: 4 })),
  root('repl', () => ({ op: 'repl', ...replHello('node-1', { capabilities: ['identity_fence'] }) }), {
    name: 'repl hello', covers: ['ReplRequest:hello'],
  }),
  root('repl', () => ({
    op: 'repl',
    ...replPull({ db: 'app', repo: 'main', fromVersion: (1n << 53n) + 1n, limit: 100, waitMs: 250 }),
  }), { name: 'repl pull', covers: ['ReplRequest:pull'] }),
];

const publicKey = bytes(32);

const credentials: readonly NamedCase[] = [
  root('create_scram_user', () =>
    sentBy((send) => createScramUser('alice', 'not-a-secret', ['reader'], send, () => TAG))),
  root('set_superuser', () => setSuperuser(signer, 'bob', true)),
  root('set_replicator', () => setReplicator(signer, 'carol', false)),
  root('change_password_challenge', () => ({ op: 'change_password_challenge', client_nonce_cp: bytes(32) })),
  ...(['keep_active', 'revoke_all'] as const).map((active_keys) => root('change_password_verify', () => ({
    op: 'change_password_verify',
    client_proof_old: bytes(32, 1),
    new_salt: bytes(16, 2),
    new_stored_key: bytes(32, 3),
    new_server_key: bytes(32, 4),
    active_keys,
  }), { name: `change_password_verify ${active_keys}`, covers: [`ActiveKeysChoice:${active_keys}`] })),
  root('list_auth_keys', () => listAuthKeys({ forUser: 'alice' })),
  root('list_auth_keys', () => listAuthKeys(), { name: 'list_auth_keys of the caller' }),
  root('begin_auth_key_enrollment', () => beginAuthKeyEnrollment(publicKey, 'laptop', { forUser: 'alice' }), {
    covers: ['AuthKeyAlgorithm:ed25519'],
  }),
  root('add_auth_key', () => addAuthKey('challenge-7', publicKey, bytes(64))),
  root('revoke_auth_key', () => revokeAuthKey('key_7', { forUser: 'alice' })),
];

export const roots: readonly NamedCase[] = [...transactions, ...reads, ...sessions, ...credentials];
