/**
 * COMPATIBILITY FACADE of the numeric dial bridge (task #2210, lane A2).
 *
 * The bridge itself lives one level up in `adapters/impl/c4d/bridge/`:
 * `db-bridge.ts` exposes the ONE internal lowering + projection API
 * (`lowerDbRequest`, `decodeDbReply`, `takeCheckedGrants`,
 * `deriveGrantExpectations`) and documents it in its module header. This
 * module keeps the four names the public clients already import
 * (`core/client/client.ts`, `core/client/db.ts`, `entry/ws/*`) so the
 * production paths keep working unchanged until lane B2 rebinds them; the
 * names are now pure delegations, with no lowering logic of their own.
 *
 * Every request-side decision — the BatchOp discriminator rule, the
 * `QueryEntry` metadata split, the table-ref forms, filters, data rows,
 * write operands, `forEach`/sub-batch/deliver modes and all 23 roots —
 * lives in `lower-batch.ts`/`lower-filter.ts`/`lower-value.ts`/
 * `lower-schema.ts`; every reply-side decision (the DB root grammar, the
 * fail-closed named refusal, the grant slots, the public projection) lives
 * in `db-bridge.ts`/`project-result.ts`.
 */

import {
  BATCH_OP_DISCRIMINATOR_KEYS,
  decodeDbReply,
  deriveGrantExpectations,
  lowerDbRequest,
  takeCheckedGrants,
} from '../../c4d/bridge/db-bridge.js';
import type { CheckedGrant, GrantExpectation } from './grant-slot.js';

export { BATCH_OP_DISCRIMINATOR_KEYS, deriveGrantExpectations, takeCheckedGrants };
export type { CheckedGrant, GrantExpectation };

/**
 * The numeric-adapter request form of one `DbRequest`: every payload is
 * lowered by its declared type (see `lower-batch.ts` for the batch graph).
 * Returns a new object; the caller's request is never mutated.
 */
export function numericRequestForm<T extends object>(req: T): T {
  return lowerDbRequest(req);
}

/**
 * Decode one numeric `res` body: fail-closed classification, the DB root
 * decode with the request's grant expectations bound for the decode itself,
 * the public projection, and the checked grants attached out of band.
 */
export function numericDbReply(
  bytes: Uint8Array,
  expectations: ReadonlyMap<string, GrantExpectation> | undefined,
): Record<string, unknown> {
  return decodeDbReply(bytes, expectations);
}
