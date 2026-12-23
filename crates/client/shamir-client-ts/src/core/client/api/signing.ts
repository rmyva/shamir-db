/**
 * Tagging operations with the session's HMAC, as `Client::sign_op` does in the
 * Rust SDK.
 *
 * PLATFORM-AGNOSTIC.
 */

import { canonicalBatchOp, hasCanonicalForm, type BatchCanonicalOp } from '../../protocol/hmac.js';
import type { HmacSigner } from '../../types/access/admin.js';

type Rec = Record<string, unknown>;

function isRec(value: unknown): value is Rec {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

/** Sign every entry of a sub-batch body. */
function signBody(signer: HmacSigner, db: string, body: Rec): Rec {
  if (!isRec(body['queries'])) return body;
  const queries = Object.fromEntries(
    Object.entries(body['queries']).map(([alias, entry]) => [alias, signBatchOp(signer, db, entry as object)]),
  );
  return { ...body, queries };
}

/**
 * A copy of `op` tagged for `db` (the database its batch runs on), replacing
 * any tag it carries. Operations inside a sub-batch or a loop body are tagged
 * too; an operation the server cannot gate is returned unchanged.
 */
export function signBatchOp<T extends object>(signer: HmacSigner, db: string, op: T): T {
  const record = op as Rec;
  for (const container of ['batch', 'for_each']) {
    const body = record[container];
    if (isRec(body)) return { ...record, [container]: signBody(signer, db, body) } as T;
  }
  if (!hasCanonicalForm(record)) return op;
  const hmac = signer.hmacTagHex(canonicalBatchOp(db, record as unknown as BatchCanonicalOp));
  return { ...record, hmac } as T;
}
