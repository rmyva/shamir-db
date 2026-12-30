/**
 * The members the client gives as one type whatever their size: a version of 7
 * is `7n`, as from `ShamirClient`, although JSON writes `7`.
 *
 * PLATFORM-AGNOSTIC.
 */

import { setNamed } from '../../../support/dictionary/field-map.js';
import type { VisibilityState } from '../../../visibility/types.js';
import { keepBigInt, normalizeVisibility, position } from '../../../visibility/positions.js';
import { decodeActivityPage } from '../../admin/activity/decode.js';
import {
  decodeAuthKeyAdded,
  decodeAuthKeyEnrollmentChallenge,
  decodeAuthKeysListed,
} from '../../admin/auth-key/decode.js';
import type { NamedReply } from '../model.js';
import { isMembers } from './reader.js';

type Members = Record<string, unknown>;

const TRANSACTION_POSITIONS = ['tx_id', 'snapshot_version', 'commit_version'] as const;

/** What a reply tells of a transaction, committed or not. */
export function transactionInfo(raw: unknown): unknown {
  if (!isMembers(raw)) return raw;
  const transaction: Members = { ...raw };
  for (const name of TRANSACTION_POSITIONS) {
    if (transaction[name] !== undefined) transaction[name] = position(transaction[name]);
  }
  if (transaction['visibility'] !== undefined) {
    transaction['visibility'] = normalizeVisibility(transaction['visibility'] as VisibilityState);
  }
  return keepBigInt(transaction, TRANSACTION_POSITIONS);
}

/** The result of one operation; a write has the receipt of its commit. */
function queryResult(raw: unknown): unknown {
  if (!isMembers(raw) || raw['receipt'] === undefined) return raw;
  return { ...raw, receipt: transactionInfo(raw['receipt']) };
}

function batchResponse(raw: unknown): unknown {
  if (!isMembers(raw)) return raw;
  const response: Members = { ...raw };
  const given = raw['results'];
  if (isMembers(given)) {
    const results: Members = {};
    for (const [alias, result] of Object.entries(given)) setNamed(results, alias, queryResult(result));
    response['results'] = results;
  }
  if (raw['transaction'] !== undefined) response['transaction'] = transactionInfo(raw['transaction']);
  return response;
}

/** `reply`, which is no refusal, with the types `NamedReply` declares. */
export function typedReply(reply: Members): NamedReply {
  const withMembers = (members: Members): Members => ({ ...reply, ...members });
  const typed = (): Members => {
    switch (reply['kind']) {
      case 'batch':
      case 'tx_batch':
        return withMembers({ response: batchResponse(reply['response']) });
      case 'tx_opened':
        return keepBigInt(
          withMembers({ snapshot_version: position(reply['snapshot_version']) }),
          ['snapshot_version'],
        );
      case 'tx_committed':
        return withMembers({ transaction: transactionInfo(reply['transaction']) });
      case 'visibility_observed':
        return keepBigInt(withMembers({
          version: position(reply['version']),
          visibility: normalizeVisibility(reply['visibility'] as VisibilityState),
        }), ['version']);
      case 'activity_page':
        return withMembers({ page: decodeActivityPage(reply['page']) });
      case 'auth_keys_listed':
        return withMembers({ keys: decodeAuthKeysListed(reply).keys });
      case 'auth_key_enrollment_challenge':
        return withMembers({ expires_at_ns: decodeAuthKeyEnrollmentChallenge(reply).expires_at_ns });
      case 'auth_key_added':
        return withMembers({ key: decodeAuthKeyAdded(reply).key });
      default:
        return reply;
    }
  };
  return typed() as unknown as NamedReply;
}
