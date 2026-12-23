// `{ signal: AbortSignal }` of the calls that go straight to the native client;
// those lowered by the executor take the signal from `@shamir/client`.

'use strict';

const { errorClasses: { ShamirAbortError } } = require('../errors.js');

/**
 * `start()`, ended at once by the signal of `options`. A signal already aborted
 * sends nothing; a later abort leaves the request running and drops its reply,
 * so only a `repeatable` call keeps a known outcome.
 */
function abortable(options, start, { repeatable = false } = {}) {
  const signal = options?.signal;
  if (signal === undefined) return start();
  if (signal.aborted) return Promise.reject(new ShamirAbortError(signal.reason, false));
  // Invoked now: the native methods copy their arguments before they return.
  const reply = (async () => start())();
  return new Promise((resolve, reject) => {
    const onAbort = () => reject(new ShamirAbortError(signal.reason, !repeatable));
    signal.addEventListener('abort', onAbort, { once: true });
    reply.then(resolve, reject).finally(() => signal.removeEventListener('abort', onAbort));
  });
}

module.exports = { abortable };
