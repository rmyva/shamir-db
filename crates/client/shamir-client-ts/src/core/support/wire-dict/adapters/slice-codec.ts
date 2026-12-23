/**
 * Deferred access to the slice codec (`root/nested.ts` `SLICE_CODEC`) for
 * adapters that decode a member THROUGH it (`TransactionInfo`'s
 * `Option<VisibilityState>`). The holder breaks the static import cycle
 * `registry → impl/transaction-info → root/nested → adapters/index`:
 * `root/nested.ts` publishes its codec after its module body defines it,
 * and the adapter resolves it lazily at first use — fail-closed if the
 * wire dictionary root was never imported (a wiring bug, not a decode
 * error).
 */

import type { SliceCodec } from '../root/payload.js';

let codec: SliceCodec | undefined;

/** Publish the root slice codec (called once by `root/nested.ts`). */
export function publishSliceCodec(value: SliceCodec): void {
  if (codec !== undefined) {
    throw new Error('wire dictionary adapters: slice codec published twice');
  }
  codec = value;
}

/** The published slice codec, or a fail-closed wiring error. */
export function sliceCodec(): SliceCodec {
  if (codec === undefined) {
    throw new Error('wire dictionary adapters: slice codec not published (import the wire dictionary root first)');
  }
  return codec;
}
