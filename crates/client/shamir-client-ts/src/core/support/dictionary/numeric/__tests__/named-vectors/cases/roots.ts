import { readFileSync } from 'node:fs';
import type { NamedCase } from '../build-row.js';
import { CURRENT_QUERY_LANG_VERSION } from '../../../../../../protocol/scram.js';
import { Batch } from '../../../../../../builders/write/batch.js';
import { Query } from '../../../../../../builders/read/query.js';
import { filter } from '../../../../../../builders/read/filter.js';
import { createCursor, fetchNext, cancelCursor } from '../../../../../../builders/read/cursor.js';
import { admin as adminBuilders } from '../../../../../../builders/admin/admin.js';
import { listAuthKeys, beginAuthKeyEnrollment, addAuthKey, revokeAuthKey } from '../../../../../../builders/admin/auth-key/wire.js';
import { replHello } from '../../../../../../builders/stream/replication.js';
import { execute } from '../../fixtures.js';
import { DB_REQUEST_IDS } from '../../../../../wire-dict/ids/generated/ids.gen.js';
import { decodeDbRequest, type DbRequestValue } from '../../../../../wire-dict/root/request.js';

const numericVectorsUrl = new URL(
  '../../../../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
);
type NumericVector = { type: string; kind: string; hex: string };
const rootVectorByOp = new Map<string, DbRequestValue>();
for (const vector of JSON.parse(readFileSync(numericVectorsUrl, 'utf8')) as NumericVector[]) {
  if (vector.type !== 'DbRequest' || vector.kind !== 'accept') continue;
  const request = decodeDbRequest(Buffer.from(vector.hex, 'hex'));
  if (DB_REQUEST_IDS[request.op as keyof typeof DB_REQUEST_IDS] !== undefined && !rootVectorByOp.has(request.op)) {
    rootVectorByOp.set(request.op, request);
  }
}

function vectorRequest(op: keyof typeof DB_REQUEST_IDS): DbRequestValue {
  const request = rootVectorByOp.get(op);
  if (request === undefined) throw new TypeError(`missing accepted DbRequest vector for ${op}`);
  return request;
}

const signer = {
  hmacTagHex: (canonical: Uint8Array) => {
    let hash = 0x811c9dc5;
    for (const byte of canonical) hash = Math.imul(hash ^ byte, 0x01000193) >>> 0;
    return hash.toString(16).padStart(8, '0').repeat(8);
  },
};
const publicKey = Uint8Array.from({ length: 32 }, (_, index) => index + 1);
const signature = Uint8Array.from({ length: 64 }, (_, index) => index + 1);

/** Transaction and cursor roots not already exercised by execute batches. */
export const roots: readonly NamedCase[] = [
  {
    name: 'root-tx-begin',
    covers: ['root:tx_begin'],
    request: () => ({
      op: 'tx_begin',
      query_version: CURRENT_QUERY_LANG_VERSION,
      db: 'app',
      repo: 'main',
      isolation: 'serializable',
    }),
  },
  {
    name: 'root-tx-execute',
    covers: ['root:tx_execute'],
    dictionary: 'full',
    request: () => ({
      op: 'tx_execute',
      query_version: CURRENT_QUERY_LANG_VERSION,
      db: 'app',
      tx_handle: 41n,
      batch: Batch.create(1)
        .add('read', Query.from('people').where(filter.eq('age', 37)).build())
        .build(),
    }),
  },
  {
    name: 'root-tx-commit',
    covers: ['root:tx_commit'],
    request: () => ({
      op: 'tx_commit',
      query_version: CURRENT_QUERY_LANG_VERSION,
      db: 'app',
      tx_handle: 41n,
    }),
  },
  {
    name: 'root-tx-rollback',
    covers: ['root:tx_rollback'],
    request: () => ({ op: 'tx_rollback', db: 'app', tx_handle: 41n }),
  },
  {
    name: 'root-create-cursor',
    covers: ['root:create_cursor'],
    dictionary: 'full',
    request: () => createCursor(
      'app',
      Query.from('people').where(filter.eq('age', 37)),
      25,
    ),
  },
  {
    name: 'root-fetch-next',
    covers: ['root:fetch_next'],
    request: () => fetchNext(17n, 25),
  },
  {
    name: 'root-cancel-cursor',
    covers: ['root:cancel_cursor'],
    request: () => cancelCursor(17n),
  },
  {
    name: 'root-ping',
    covers: ['root:ping'],
    // There is no public ping request builder; use the accepted wire-vector shape.
    request: () => vectorRequest('ping'),
  },
  {
    name: 'root-wait-for-visibility',
    covers: ['root:wait_for_visibility'],
    // The public method sends this request internally and exposes no sync request builder.
    request: () => vectorRequest('wait_for_visibility'),
  },
  {
    name: 'root-execute',
    covers: ['root:execute'],
    dictionary: 'full',
    request: () => execute({ read: Query.from('people').where(filter.eq('age', 37)).build() }),
  },
  {
    name: 'root-create-scram-user',
    covers: ['root:create_scram_user'],
    // User creation is an async signed client method, not a synchronous request builder.
    request: () => vectorRequest('create_scram_user'),
  },
  {
    name: 'root-repl',
    covers: ['root:repl'],
    request: () => ({ op: 'repl', ...replHello('named-vector-node') }),
  },
  {
    name: 'root-change-password-challenge',
    covers: ['root:change_password_challenge'],
    // Password-change requests are assembled inside the async SCRAM flow.
    request: () => vectorRequest('change_password_challenge'),
  },
  {
    name: 'root-change-password-verify',
    covers: ['root:change_password_verify'],
    // Password-change requests are assembled inside the async SCRAM flow.
    request: () => vectorRequest('change_password_verify'),
  },
  {
    name: 'root-set-superuser',
    covers: ['root:set_superuser'],
    request: () => adminBuilders.setSuperuser(signer, 'bob', true),
  },
  {
    name: 'root-set-replicator',
    covers: ['root:set_replicator'],
    request: () => adminBuilders.setReplicator(signer, 'carol', true),
  },
  {
    name: 'root-status',
    covers: ['root:status'],
    request: () => adminBuilders.operatorStatus(),
  },
  {
    name: 'root-get-ddl-op-status',
    covers: ['root:get_ddl_op_status'],
    // The public status method sends its request internally and exposes no request builder.
    request: () => vectorRequest('get_ddl_op_status'),
  },
  {
    name: 'root-get-record',
    covers: ['root:get_record'],
    request: () => adminBuilders.getRecord('app', 'main', 'people', new Uint8Array(16).fill(7)),
  },
  {
    name: 'root-list-auth-keys',
    covers: ['root:list_auth_keys'],
    request: () => listAuthKeys({ forUser: 'alice' }),
  },
  {
    name: 'root-begin-auth-key-enrollment',
    covers: ['root:begin_auth_key_enrollment'],
    request: () => beginAuthKeyEnrollment(publicKey, 'named-vector-key', { forUser: 'alice' }),
  },
  {
    name: 'root-add-auth-key',
    covers: ['root:add_auth_key'],
    request: () => addAuthKey('challenge-7', publicKey, signature, { forUser: 'alice' }),
  },
  {
    name: 'root-revoke-auth-key',
    covers: ['root:revoke_auth_key'],
    request: () => revokeAuthKey('key_7', { forUser: 'alice' }),
  },
  {
    name: 'root-logout',
    covers: ['root:logout'],
    request: () => adminBuilders.logout(true),
  },
  {
    name: 'root-kick-sessions',
    covers: ['root:kick_sessions'],
    request: () => adminBuilders.kickSessions(signer, 'alice', 19),
  },
  {
    name: 'root-open-rest-session',
    covers: ['root:open_rest_session'],
    // REST session opening is performed by the async session method, not a request builder.
    request: () => vectorRequest('open_rest_session'),
  },
  {
    name: 'root-issue-rest-nonces',
    covers: ['root:issue_rest_nonces'],
    // REST nonce issuance is performed by the session method, not a request builder.
    request: () => vectorRequest('issue_rest_nonces'),
  },
];
