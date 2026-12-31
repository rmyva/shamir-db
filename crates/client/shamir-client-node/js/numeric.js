// The optional peer `@shamir/client`: its numeric executor lowers names to ids
// and back, its builders make the requests. One executor per client.

'use strict';

const { peerDependencies } = require('../package.json');

const PEER = '@shamir/client';
const MIN_I64 = -(1n << 63n);
const MAX_U64 = (1n << 64n) - 1n;

/**
 * `true` for an object copied member by member. A built-in, an object with
 * `toJSON` and a class instance without own members are passed on as they are:
 * a copy would be another value, and `@shamir/client` refuses the original.
 */
function isCopyable(value) {
  if (Object.prototype.toString.call(value) !== '[object Object]') return false;
  if (typeof value.toJSON === 'function') return false;
  const prototype = Object.getPrototypeOf(value);
  // Any realm's `Object.prototype` has no prototype of its own.
  return prototype === null || Object.getPrototypeOf(prototype) === null
    || Object.keys(value).length > 0;
}

/**
 * The mark of what `float(n)` of `@shamir/client` returns, a frozen object. A
 * copy that kept the class has it as `false`, and the SDK refuses that one.
 */
const FLOAT = Symbol.for('@shamir/client.float');

/** Levels of nesting a request can have. */
const MAX_NESTING = 256;

/**
 * Copy of a request taken before the first `await`, so later changes by the
 * caller are not sent. `check` sees every number of it. `around` are the
 * objects `value` lies in.
 */
function copied(value, check, around = new Set()) {
  if (typeof value === 'bigint' || typeof value === 'number') check?.(value);
  if (value === null || typeof value !== 'object') return value;
  if (value instanceof Uint8Array) return new Uint8Array(value);
  // A value inside of itself or too deep is passed on: the SDK refuses it with its place.
  if (around.has(value) || around.size > MAX_NESTING) return value;
  if (value[FLOAT] !== undefined || (!Array.isArray(value) && !isCopyable(value))) return value;
  around.add(value);
  const inner = (item) => copied(item, check, around);
  let copy;
  if (Array.isArray(value)) {
    copy = value.map(inner);
  } else {
    copy = Object.fromEntries(Object.entries(value).map(([key, item]) => [key, inner(item)]));
    // The mark of a `filter.*` expression is a symbol; without it the SDK refuses the copy.
    for (const symbol of Object.getOwnPropertySymbols(value)) {
      Object.defineProperty(copy, symbol, Object.getOwnPropertyDescriptor(value, symbol));
    }
  }
  around.delete(value);
  return copy;
}

/** Refuses an integer the wire cannot carry. */
function checkInteger(value) {
  if (typeof value === 'bigint' && (value < MIN_I64 || value > MAX_U64)) {
    throw new RangeError('BigInt outside MessagePack int64/uint64 range');
  }
  if (Number.isInteger(value) && !Number.isSafeInteger(value)) {
    throw new RangeError('Unsafe integer Number; use BigInt');
  }
}

/** The copy of a request for the numeric wire. */
const snapshot = (value) => copied(value, checkInteger);

/** `@shamir/client` sets it: the members of an object that stay `bigint`. */
const BIGINT_MEMBERS = Symbol.for('shamir.bigintMembers');

/**
 * Integers that are exact as `number` become one; the rest stay `bigint`, and
 * so do the members `@shamir/client` names (ids and versions).
 */
function publicNumbers(value) {
  if (typeof value === 'bigint') {
    return value >= BigInt(Number.MIN_SAFE_INTEGER) && value <= BigInt(Number.MAX_SAFE_INTEGER)
      ? Number(value) : value;
  }
  if (ArrayBuffer.isView(value) || value?.[FLOAT] === true) return value;
  if (Array.isArray(value)) return value.map(publicNumbers);
  if (value !== null && typeof value === 'object') {
    const kept = value[BIGINT_MEMBERS];
    const out = Object.fromEntries(Object.entries(value).map(([key, item]) =>
      [key, kept?.includes(key) ? item : publicNumbers(item)]));
    // What the SDK attaches out of band (the checked grants) travels with it.
    for (const symbol of Object.getOwnPropertySymbols(value)) {
      Object.defineProperty(out, symbol, Object.getOwnPropertyDescriptor(value, symbol));
    }
    return out;
  }
  return value;
}

/** `true` when the failed import is of the peer itself, not of something it needs. */
function isPeerMissing(error) {
  if (error.code === 'ERR_PACKAGE_PATH_NOT_EXPORTED') return /@shamir[\\/]client/.test(error.message);
  return error.code === 'ERR_MODULE_NOT_FOUND' &&
    /Cannot find (?:package|module) '[^']*@shamir[\\/]client/.test(error.message);
}

function peerImport(load) {
  let module;
  return () => {
    module ??= load().catch((error) => {
      module = undefined;
      if (!isPeerMissing(error)) throw error;
      const version = peerDependencies[PEER];
      throw new Error(
        `this call needs ${PEER} ${version}, the optional peer dependency that turns field names ` +
          `into ids: npm install ${PEER}@${version} (release file shamir-client-ts-<tag>.tgz)`,
        { cause: error },
      );
    });
    return module;
  };
}

const importNumeric = peerImport(() => import('@shamir/client/numeric'));
let numericModule;
let numericFailure;
/** `@shamir/client/numeric`: the executor. */
const loadNumeric = () => importNumeric().then(
  (module) => (numericModule = module),
  (error) => {
    numericFailure = error;
    throw error;
  },
);
const importSdk = peerImport(() => import('@shamir/client'));
let sdkModule;
let sdkFailure;
/** `@shamir/client`: the builders, the facade and the cursor iterator. */
const loadSdk = () => importSdk().then(
  (module) => (sdkModule = module),
  (error) => {
    sdkFailure = error;
    throw error;
  },
);

function loaded(module, failure) {
  if (module === undefined) {
    throw failure ?? new Error(`${PEER} is not loaded: connect with this package first`);
  }
  return module;
}

/** The loaded `@shamir/client`, for the calls that cannot wait for it. */
const requireSdk = () => loaded(sdkModule, sdkFailure);
/** The loaded `@shamir/client/numeric`, likewise. */
const requireNumeric = () => loaded(numericModule, numericFailure);

/** Requests with a challenge consumed by their first attempt. */
const SPENT_REQUESTS = new Set(['change_password_verify', 'add_auth_key']);

/** The server's refusals, each with the operation it names. */
const serverRefusals = new WeakMap();

/**
 * `error` of a refused `request` with what is known of its writes, by the rule
 * of `@shamir/client`. Without that peer only the code tells it.
 */
async function refused(error, request) {
  if (!serverRefusals.has(error)) return error;
  const refusal = serverRefusals.get(error);
  const metadata = Array.isArray(refusal) ? { op_trace: refusal } : refusal;
  if (typeof error.unknownOutcome === 'boolean') {
    const spent = SPENT_REQUESTS.has(request?.op);
    if (spent || error.unknownOutcome) error.retryable = false;
    if ((spent || error.unknownOutcome) &&
        (error.clientAction === 'retry_with_backoff' || error.clientAction === 'refresh_or_backoff')) {
      error.clientAction = undefined;
    }
    return error;
  }
  const numeric = await loadNumeric().catch(() => undefined);
  if (numeric === undefined) return error;
  return numeric.refusedRequest(error, request, {
    ...(metadata?.op_trace === undefined ? {} : { op_trace: metadata.op_trace }),
    ...(metadata?.repo === undefined ? {} : { repo: metadata.repo }),
  });
}

/** `read` of the reply to a request without names; a refusal is judged by `op`, its name. */
async function answered(op, read) {
  try {
    return await read();
  } catch (error) {
    throw await refused(error, { op });
  }
}

/**
 * One executor, and so one dictionary cache, per client instance.
 * `transportOf(client)` gives the native calls it sends through;
 * `deliveredOf(client)` the dictionaries its authorization delivered, which
 * seed the cache.
 */
function executorCache(transportOf, deliveredOf = () => undefined) {
  const executors = new WeakMap();
  const caches = new WeakMap();
  const executorFor = (client) => {
    let executor = executors.get(client);
    if (executor === undefined) {
      executor = loadNumeric().then(({ createNumericExecutor, DictionaryCache, decodeDictionarySnapshots }) => {
        const cache = new DictionaryCache();
        const delivered = deliveredOf(client);
        if (delivered !== undefined) cache.applySnapshots(decodeDictionarySnapshots(delivered));
        caches.set(client, cache);
        return createNumericExecutor(transportOf(client), cache);
      });
      executors.set(client, executor);
      executor.catch(() => executors.delete(client));
    }
    return executor;
  };
  /** The cache of the executor of `client`, once it exists. */
  executorFor.dictionariesOf = (client) => caches.get(client);
  return executorFor;
}

module.exports = {
  copied,
  snapshot,
  publicNumbers,
  loadNumeric,
  loadSdk,
  requireSdk,
  requireNumeric,
  executorCache,
  serverRefusals,
  SPENT_REQUESTS,
  refused,
  answered,
};
