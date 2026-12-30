/**
 * The JSON a mcp-jack client resolves with -> what `ShamirClient` gives for
 * the same reply (`crates/query/shamir-query-named/NAMED_FORM.md`, sections 11
 * to 16).
 *
 * PLATFORM-AGNOSTIC.
 */

import { NamedFormError } from '../error.js';
import type { NamedReply, NamedRequest } from '../model.js';
import { isMembers, ReplyReader } from './reader.js';
import { isRefusal, refusalOf } from './refusal.js';
import { typedReply } from './typed.js';

/** The request has run by now, so whatever is wrong with the reply leaves its outcome open. */
function broken(place: string, reason: string): NamedFormError {
  return new NamedFormError(place, reason, true);
}

function parsed(text: string): unknown {
  try {
    return JSON.parse(text);
  } catch (error) {
    throw broken('$', `the reply is not JSON: ${(error as Error).message}`);
  }
}

/** What `read` makes of the reply; a member it cannot read breaks the whole. */
function whole<T>(read: () => T): T {
  try {
    return read();
  } catch (error) {
    throw error instanceof NamedFormError ? error : broken('$', (error as Error).message);
  }
}

/**
 * The reply with its values: integers beyond 2^53 are `bigint`, bytes
 * `Uint8Array`, a record is an object. `reply` is the text, or the object it
 * was parsed to (`structuredContent`).
 *
 * A refusal, and a transaction that was not committed, throw a `ShamirDbError`
 * whose `outcome` and `retryable` are those of the reply.
 *
 * `request` is what `toNamedRequest` gave. A reply does not say which `value`
 * holds the results of a nested batch or loop; without the request the
 * positions in their receipts stay numbers, while every other is a `bigint`.
 */
export function fromNamedReply(reply: unknown, request?: NamedRequest): NamedReply {
  const value = new ReplyReader().read(typeof reply === 'string' ? parsed(reply) : reply);
  if (!isMembers(value) || typeof value['kind'] !== 'string') {
    throw broken('$.kind', 'a reply names itself in this member');
  }
  if (isRefusal(value)) throw whole(() => refusalOf(value));
  return whole(() => typedReply(value, request?.['batch']));
}
