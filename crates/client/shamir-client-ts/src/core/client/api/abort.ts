/**
 * How a call ends when its `AbortSignal` fires: the same for `ShamirClient`
 * and for a host that runs the numeric executor over its own transport.
 *
 * PLATFORM-AGNOSTIC.
 */

import { ShamirAbortError } from '../../support/errors.js';

/** The state of one call across its frames (a stale dictionary resends). */
export interface Call {
  readonly signal: AbortSignal | undefined;
  sent: boolean;
  /** Reject the frame currently waiting for its reply. */
  drop?: (error: Error) => void;
}

/**
 * `reply`, or at once a {@link ShamirAbortError} when the signal of `call`
 * fires; the reply that comes later is dropped. The outcome is unknown only
 * for a sent request that may not be repeated.
 */
export function abortable<T>(call: Call, repeatable: boolean, reply: Promise<T>): Promise<T> {
  const { signal } = call;
  if (signal === undefined) return reply;
  return new Promise<T>((resolve, reject) => {
    const onAbort = (): void => {
      const error = new ShamirAbortError(signal.reason, call.sent && !repeatable);
      call.drop?.(error);
      reject(error);
    };
    signal.addEventListener('abort', onAbort, { once: true });
    void reply.then(resolve, reject).finally(() => signal.removeEventListener('abort', onAbort));
  });
}
