/**
 * A built request -> the JSON a mcp-jack client sends as `arguments` of the
 * tool `request` (`crates/query/shamir-query-named/NAMED_FORM.md`). It needs
 * no connection: names stay names, and the server resolves them.
 *
 * PLATFORM-AGNOSTIC.
 */

import { hasCanonicalRequest } from '../../../protocol/hmac.js';
import { CURRENT_QUERY_LANG_VERSION } from '../../../protocol/scram.js';
import { DB_REQUEST_IDS } from '../../../support/wire-dict/ids/generated/ids.gen.js';
import { NamedFormError } from '../error.js';
import type { BatchBody, NamedBatchOptions, NamedRequest, NamedRequestOptions, RootRequest } from '../model.js';
import { settleHmac } from './confirm.js';
import { dbRequest, isRootRequest } from './roots.js';
import { Tagger } from './tagger.js';

/** The requests that say which version of the query language they are in. */
const VERSIONED: ReadonlySet<string> = new Set([
  'execute', 'tx_begin', 'tx_execute', 'tx_commit', 'wait_for_visibility', 'create_cursor',
]);

function rootOf(request: RootRequest | BatchBody, db: string | undefined): RootRequest {
  if (isRootRequest(request)) {
    if (db !== undefined) {
      throw new NamedFormError('$.db', `"${request.op}" names its database itself: leave the option db out`);
    }
    return request;
  }
  if (db === undefined) {
    throw new NamedFormError('$.db', 'a batch runs on a database: toNamedRequest(batch, { db })');
  }
  return dbRequest.execute(db, request);
}

/**
 * `request` in the named form, every value exact: a `bigint`, bytes, a float
 * JSON would change and a stored map that looks like a tag are tagged.
 *
 * `request` is a batch, a query or a single operation, with the database in
 * `options.db`; or any other request of the protocol (`createCursor`,
 * `dbRequest.txBegin`). What the named form refuses throws a
 * {@link NamedFormError} with its place. JavaScript has one number: `5.0` is
 * the integer 5, `float(5)` the float.
 */
export function toNamedRequest(request: RootRequest, options?: NamedRequestOptions): NamedRequest;
export function toNamedRequest(body: BatchBody, options: NamedBatchOptions): NamedRequest;
export function toNamedRequest(
  request: RootRequest | BatchBody,
  options: NamedRequestOptions & { db?: string } = {},
): NamedRequest {
  const root = rootOf(request, options.db);
  const { op } = root;
  if (!Object.hasOwn(DB_REQUEST_IDS, op)) throw new NamedFormError('$.op', `there is no request "${op}"`);
  const isConfirmed = options.confirm === true;
  const named = new Tagger(isConfirmed).tag(root, 'form') as Record<string, unknown>;
  // The builders write it; a request written out may leave it to this one.
  if (VERSIONED.has(op) && named['query_version'] === undefined) {
    named['query_version'] = CURRENT_QUERY_LANG_VERSION;
  }
  if (hasCanonicalRequest(op)) settleHmac(named, isConfirmed);
  return named as NamedRequest;
}
