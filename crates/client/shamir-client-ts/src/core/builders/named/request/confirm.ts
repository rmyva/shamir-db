/**
 * The confirmation of destructive operations. Over mcp-jack a caller has no
 * session to make a tag from: it writes the word `confirm`, and the server
 * makes the tag.
 */

import type { HmacSigner } from '../../../types/schema/ddl.js';

const CONFIRMED = 'confirm';

/**
 * Stands where no tag could be made. `toNamedRequest` takes it off every
 * operation of a batch. Where it is sent, by a client with a connection or in
 * the body of a migration, the server refuses the operation.
 */
const UNSIGNED = 'unsigned';

/**
 * The signer for builders that ask for one where there is no connection:
 * `dropTable(offlineSigner, 'app', 'main', 'old')`. It is for
 * `toNamedRequest` only and confirms nothing; the option `confirm` does.
 */
export const offlineSigner: HmacSigner = { hmacTagHex: () => UNSIGNED };

/** Settle the `hmac` of an operation that has this member. */
export function settleHmac(operation: Record<string, unknown>, isConfirmed: boolean): void {
  if (isConfirmed) operation['hmac'] = CONFIRMED;
  else if (operation['hmac'] === UNSIGNED) delete operation['hmac'];
}
