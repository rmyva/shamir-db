/**
 * The members the client gives as one type whatever their size: a version of 7
 * is `7n`, as from `ShamirClient`, although JSON writes `7`.
 *
 * PLATFORM-AGNOSTIC.
 */

import { setNamed } from '../../../support/dictionary/field-map.js';
import type { VisibilityState } from '../../../visibility/types.js';
import { keepBigInt, normalizeVisibility, position } from '../../../visibility/positions.js';
import type { NamedSubscribeGrant } from '../../../types/stream/subscribe.js';
import { decodeActivityPage } from '../../admin/activity/decode.js';
import {
  decodeAuthKeyAdded,
  decodeAuthKeyEnrollmentChallenge,
  decodeAuthKeysListed,
} from '../../admin/auth-key/decode.js';
import { NamedFormError, placeText, type Step } from '../error.js';
import type { NamedReply } from '../model.js';
import { isMembers } from './reader.js';

type Members = Record<string, unknown>;

const TRANSACTION_POSITIONS = ['tx_id', 'snapshot_version', 'commit_version'] as const;
const DURABILITY_LIMITS = [
  'wal_retention_max_bytes', 'changelog_retention_max_age_secs', 'changelog_retention_max_bytes',
] as const;

/** `raw` with its members `names` as `bigint`. */
function widened(raw: Members, names: readonly string[]): Members {
  const members: Members = { ...raw };
  for (const name of names) if (members[name] != null) members[name] = position(members[name]);
  return members;
}

/** The same, and Node keeps them as `bigint` too. */
function exact(raw: Members, names: readonly string[]): Members {
  return keepBigInt(widened(raw, names), names);
}

/** The `records` of `reply` with those of `members` they have as `bigint`. */
function exactRecords(reply: Members, members: readonly string[]): unknown {
  const { records } = reply;
  return Array.isArray(records)
    ? records.map((record) => (isMembers(record) ? exact(record, members) : record))
    : records;
}

function changesSinceRecord(raw: unknown): unknown {
  if (!isMembers(raw) || raw['typedReply'] !== 4) return raw;
  const record: Members = { ...raw };
  if (raw['lineage_id'] != null) {
    if (typeof raw['lineage_id'] !== 'string' || !/^[0-9a-f]{32}$/.test(raw['lineage_id'])) {
      throw new NamedFormError('lineage_id', 'a repository lineage is 32 lowercase hexadecimal characters', true);
    }
    record['lineage_id'] = raw['lineage_id'];
  } else {
    delete record['lineage_id'];
  }
  if (raw['history_epoch'] != null) {
    record['history_epoch'] = position(raw['history_epoch']);
  } else {
    delete record['history_epoch'];
  }
  return keepBigInt(record, ['history_epoch']);
}

/** What a reply tells of a transaction, committed or not. */
export function transactionInfo(raw: Members): Members {
  const transaction = exact(raw, TRANSACTION_POSITIONS);
  if (transaction['visibility'] !== undefined) {
    transaction['visibility'] = normalizeVisibility(transaction['visibility'] as VisibilityState);
  }
  return transaction;
}

/** The transaction of a success. Any other is a refusal, so another status proves no commit. */
function committed(raw: unknown, path: readonly Step[]): Members {
  if (isMembers(raw) && raw['status'] === 'committed') return transactionInfo(raw);
  throw new NamedFormError(
    placeText([...path, 'status']),
    'a reply of success tells of a committed transaction only',
    true,
  );
}

function subscribeGrant(raw: unknown): NamedSubscribeGrant | unknown {
  if (!isMembers(raw) || typeof raw['subscriptionGrant'] !== 'boolean') return raw;
  const historyEpoch = raw['history_epoch'];
  if (historyEpoch == null) return raw as unknown as NamedSubscribeGrant;
  return keepBigInt({ ...raw, history_epoch: position(historyEpoch) }, ['history_epoch']) as unknown as NamedSubscribeGrant;
}

/** The operations of `batch`, a body of the request, by the aliases of the reply. */
function operationsOf(batch: unknown): ReadonlyMap<string, unknown> {
  const queries = isMembers(batch) && isMembers(batch['queries']) ? batch['queries'] : {};
  // A leading "@" is no part of an alias.
  return new Map(Object.entries(queries).map(([alias, entry]) => [alias.replace(/^@/, ''), entry]));
}

/**
 * The result of one operation; a write has the receipt of its commit.
 * `operation` is what the request had there: only it tells the results of a
 * nested body from a value of the application.
 */
function queryResult(raw: unknown, operation: unknown, path: readonly Step[]): unknown {
  if (!isMembers(raw)) return raw;
  const result: Members = { ...raw };
  const isChangesSince = isMembers(operation) && Object.hasOwn(operation, 'changes_since');
  if (isChangesSince && Array.isArray(raw['records'])) {
    result['records'] = raw['records'].map(changesSinceRecord);
  }
  if (raw['receipt'] != null) result['receipt'] = committed(raw['receipt'], [...path, 'receipt']);
  if (!isMembers(operation)) return result;
  const { value } = raw;
  const within = [...path, 'value'];
  if (isMembers(operation) && Array.isArray(operation['subscribe'])) {
    result['value'] = subscribeGrant(value);
  } else if (isMembers(operation['batch']) && isMembers(value)) {
    result['value'] = resultsOf(value, operation['batch'], within);
  } else if (isMembers(operation['for_each']) && Array.isArray(value)) {
    result['value'] = value.map((turn, index) => resultsOf(turn, operation['for_each'], [...within, index]));
  }
  return result;
}

/** The results of `batch`, by their aliases. */
function resultsOf(raw: unknown, batch: unknown, path: readonly Step[]): unknown {
  if (!isMembers(raw)) return raw;
  const operations = operationsOf(batch);
  const results: Members = {};
  for (const [alias, result] of Object.entries(raw)) {
    setNamed(results, alias, queryResult(result, operations.get(alias), [...path, alias]));
  }
  return results;
}

function batchResponse(raw: unknown, batch: unknown): unknown {
  if (!isMembers(raw)) return raw;
  const response: Members = { ...raw };
  if (raw['results'] !== undefined) {
    response['results'] = resultsOf(raw['results'], batch, ['response', 'results']);
  }
  if (raw['transaction'] != null) {
    response['transaction'] = committed(raw['transaction'], ['response', 'transaction']);
  }
  return response;
}

function operatorStatus(raw: unknown): unknown {
  if (!isMembers(raw) || !Array.isArray(raw['repositories'])) return raw;
  const limits = (durability: unknown): unknown =>
    isMembers(durability) ? widened(durability, DURABILITY_LIMITS) : durability;
  const repositories = raw['repositories'].map((repo: unknown) =>
    isMembers(repo) ? { ...repo, effective: limits(repo['effective']), stored: limits(repo['stored']) } : repo);
  return { ...raw, repositories };
}

/**
 * `reply`, which is no refusal, with the types `NamedReply` declares. `batch`
 * is the one of the request, if it is known.
 */
export function typedReply(reply: Members, batch: unknown): NamedReply {
  const withMembers = (members: Members): Members => ({ ...reply, ...members });
  const typed = (): Members => {
    switch (reply['kind']) {
      case 'tx_opened': {
        const widened = withMembers({
          snapshot_version: position(reply['snapshot_version']),
          ...(reply['idle_timeout_secs'] == null
            ? {}
            : { idle_timeout_secs: position(reply['idle_timeout_secs']) }),
          ...(reply['lifetime_secs'] == null
            ? {}
            : { lifetime_secs: position(reply['lifetime_secs']) }),
        });
        if (reply['idle_timeout_secs'] == null) delete widened['idle_timeout_secs'];
        if (reply['lifetime_secs'] == null) delete widened['lifetime_secs'];
        return keepBigInt(widened, ['snapshot_version', 'idle_timeout_secs', 'lifetime_secs']);
      }
      case 'batch':
      case 'tx_batch':
        return withMembers({ response: batchResponse(reply['response'], batch) });
      case 'tx_committed':
        return withMembers({ transaction: committed(reply['transaction'], ['transaction']) });
      case 'visibility_observed':
        return keepBigInt(withMembers({
          version: position(reply['version']),
          visibility: normalizeVisibility(reply['visibility'] as VisibilityState),
        }), ['version']);
      case 'status':
        return withMembers({ status: operatorStatus(reply['status']) });
      case 'activity_page':
        return withMembers({ page: decodeActivityPage(reply['page']) });
      case 'read_log':
        return exact(withMembers({ records: exactRecords(reply, ['seq', 'offset', 'time_ns']) }), ['ring_id']);
      case 'read_audit':
        return withMembers({ records: exactRecords(reply, ['seq', 'time_ns']) });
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
