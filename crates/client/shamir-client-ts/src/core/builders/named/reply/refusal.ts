/**
 * The error of a named refusal. The server knows what the request was and says
 * itself what it left and whether to repeat it; neither is derived from the
 * code here.
 *
 * PLATFORM-AGNOSTIC.
 */

import {
  ShamirDbError,
  type FaultClientAction,
  type FieldFault,
  type RequestOutcome,
} from '../../../support/errors.js';
import { VISIBILITY_CODES, VisibilityError } from '../../../visibility/errors.js';
import { isMembers } from './reader.js';
import { transactionInfo } from './typed.js';

type Members = Record<string, unknown>;

const OUTCOMES: ReadonlySet<unknown> = new Set<RequestOutcome>(['not_applied', 'applied', 'unknown']);

/** What a program must not do when the reply says not to repeat the request. */
const REPEATING_ACTIONS: ReadonlySet<unknown> = new Set<FaultClientAction>([
  'retry_with_backoff', 'refresh_or_backoff',
]);

export function isRefusal(reply: Members): boolean {
  return reply['kind'] === 'error' || reply['kind'] === 'as_of_visibility_timeout';
}

const isName = (part: unknown): part is string => typeof part === 'string';

/** One of `details`; the ids stand there only where a name is missing. */
function fieldFault(detail: Members): FieldFault {
  const { code, repo_slot, path, path_ids } = detail;
  return {
    code: String(code),
    ...(repo_slot !== undefined && { repo: repo_slot as number | bigint }),
    ...(Array.isArray(path_ids) && { path: path_ids as (number | bigint)[] }),
    ...(Array.isArray(path) && path.every(isName) && { fields: path }),
  };
}

/** `type_mismatch path=[age]`, as the client writes a refused field. */
function fieldText(detail: Members): string {
  const path = detail['path'] ?? detail['path_ids'];
  return Array.isArray(path) ? `${String(detail['code'])} path=[${path.join(',')}]` : String(detail['code']);
}

export function refusalOf(reply: Members): ShamirDbError {
  const code = String(reply['code']);
  const details = Array.isArray(reply['details']) ? reply['details'].filter(isMembers) : [];
  const words = String(reply['message'] ?? code);
  const message = details.length === 0 ? words : `${words}: ${details.map(fieldText).join('; ')}`;
  const error = VISIBILITY_CODES.has(code)
    ? new VisibilityError({ ...reply, message })
    : new ShamirDbError(code, message, details.map(fieldFault));
  // A word of a newer server proves nothing.
  const outcome = OUTCOMES.has(reply['outcome']) ? reply['outcome'] as RequestOutcome : 'unknown';
  const retryable = reply['retryable'] === true;
  const { transaction } = reply;
  return Object.assign(error, {
    outcome,
    retryable,
    unknownOutcome: outcome === 'unknown',
    clientAction: !retryable && REPEATING_ACTIONS.has(error.clientAction) ? undefined : error.clientAction,
    reply,
    ...(transaction === undefined ? {} : { transaction: transactionInfo(transaction) }),
  });
}
