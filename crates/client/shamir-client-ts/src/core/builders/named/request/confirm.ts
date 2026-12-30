/**
 * The confirmation of destructive operations. Over mcp-jack a caller has no
 * session to make a tag from: it writes the word `confirm`, and the server
 * makes the tag.
 */

import type { HmacSigner } from '../../../types/schema/ddl.js';

const CONFIRMED = 'confirm';

/** Stands where no tag could be made; it never leaves `toNamedRequest`. */
const UNSIGNED = 'unsigned';

/**
 * The signer for builders that ask for one where there is no connection:
 * `dropTable(offlineSigner, 'app', 'main', 'old')`. It confirms nothing; the
 * option `confirm` of `toNamedRequest` does.
 */
export const offlineSigner: HmacSigner = { hmacTagHex: () => UNSIGNED };

/** Settle the `hmac` of an operation that has this member. */
export function settleHmac(operation: Record<string, unknown>, isConfirmed: boolean): void {
  if (isConfirmed) operation['hmac'] = CONFIRMED;
  else if (operation['hmac'] === UNSIGNED) delete operation['hmac'];
}
