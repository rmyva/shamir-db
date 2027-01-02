// The errors of the session, the envelope, the deadline and the REST listener,
// and the parser of the exact reasons `infra_error` in `src/lib.rs` writes for them.

'use strict';

/**
 * A SCRAM login met a server with no `trustedPin` and without `acceptNewHost`:
 * it stopped before any password-derived byte was sent. Show `presentedPin`
 * (`SHA256(server_pub_key)`, 32 bytes) to the user, then retry with it as
 * `trustedPin`. Mirrors the TS SDK's `UnknownServerError`.
 */
class UnknownServerError extends Error {
  constructor(presentedPin) {
    super('unknown server: no trustedPin and acceptNewHost is not set');
    this.name = 'UnknownServerError';
    this.code = 'unknown_server';
    this.retryable = false;
    this.presentedPin = presentedPin;
  }
}

/**
 * The client's password change succeeded, so the server ended every session of
 * the account. Log in again with the new password.
 */
class PasswordChangedError extends Error {
  constructor() {
    super(
      'password changed: the server ended every session of this account; log in with the new password',
    );
    this.name = 'PasswordChangedError';
    this.code = 'password_changed';
    this.retryable = false;
  }
}

/**
 * The connection is over; never retryable as it stands. `unknownOutcome` is
 * `false` where the call changes nothing or was never sent.
 */
class ConnectionClosedError extends Error {
  constructor(cause, unknownOutcome = true) {
    super(`connection closed (${cause})`);
    this.name = 'ConnectionClosedError';
    this.code = 'connection_closed';
    this.cause = cause;
    this.retryable = false;
    this.unknownOutcome = unknownOutcome;
  }
}

/** Envelope errors sent before the request runs; after any other it may have run. */
const NOT_DISPATCHED_ENVELOPE_CODES = new Set([
  'session_expired', 'session_invalidated', 'rate_limited',
]);

/** The server refused the request envelope; `code` is the server's. */
class ServerEnvelopeError extends Error {
  constructor(code, unknownOutcome = true) {
    super(`server error [${code}]`);
    this.name = 'ServerEnvelopeError';
    this.code = code;
    // Refused before execution.
    this.retryable = code === 'rate_limited';
    this.unknownOutcome = unknownOutcome && !NOT_DISPATCHED_ENVELOPE_CODES.has(code);
  }
}

/** The session cannot be continued: log in again. */
class ReconnectRequiredError extends Error {
  constructor() {
    super('primary login required');
    this.name = 'ReconnectRequiredError';
    this.code = 'reconnect_required';
    this.requiresPrimaryLogin = true;
    this.retryable = false;
  }
}

/**
 * The server is not the pinned one: its key differs, or its proof of the key
 * did not verify. A verified signed rotation is in `rotation`; it is never
 * accepted by itself: confirm `rotation.newPin` out of band, then pass it as
 * `trustedPin`. Mirrors the TS SDK's `ServerIdentityChangedError`.
 */
class ServerIdentityChangedError extends Error {
  constructor(reason, presentedPin, rotation) {
    super(rotation === undefined
      ? `server identity changed (${reason})`
      : `server identity changed (${reason}): rotation pending, `
        + `transition until ${rotation.transitionUntilNs}`);
    this.name = 'ServerIdentityChangedError';
    this.code = 'server_identity_changed';
    this.reason = reason;
    this.retryable = false;
    this.presentedPin = presentedPin;
    this.rotation = rotation;
  }
}

/** A client deadline passed: the request's, the connect's or the login's. */
class ShamirTimeoutError extends Error {}

/**
 * No reply within `requestTimeoutMs`. A read is `retryable`; the server may
 * still apply a write, so its outcome is unknown and it is not.
 */
class RequestTimeoutError extends ShamirTimeoutError {
  constructor(message, unknownOutcome = true) {
    super(message);
    this.name = 'RequestTimeoutError';
    this.code = 'client_timeout';
    this.phase = 'request';
    this.retryable = !unknownOutcome;
    this.acknowledgement = 'unknown';
    this.unknownOutcome = unknownOutcome;
  }
}

/**
 * The connection or the login did not finish within `connectTimeoutMs` or
 * `handshakeTimeoutMs`. No request was sent, so trying again is safe.
 */
class ConnectTimeoutError extends ShamirTimeoutError {
  constructor(phase, message) {
    super(message);
    this.name = 'ConnectTimeoutError';
    this.code = 'client_timeout';
    this.phase = phase;
    this.retryable = true;
    this.unknownOutcome = false;
  }
}

/** The REST listener refused a request. A 500 does not prove a write was not applied. */
class RestHttpError extends Error {
  constructor(status, unknownOutcome = false) {
    super(`REST request failed (HTTP ${status})`);
    this.name = 'RestHttpError';
    this.code = 'rest_status';
    this.status = status;
    // Unknown where a proxy, not the pinned server, may have answered a write.
    this.retryable = !unknownOutcome && (status === 408 || status === 429 || status === 503);
    this.unknownOutcome = unknownOutcome;
  }
}

/**
 * The REST request was sent and no usable reply arrived. A write may have been
 * applied: never resend it. `unknownOutcome` is `false` for a read.
 */
class RestUnknownOutcomeError extends Error {
  constructor(detail, unknownOutcome = true) {
    super(`REST outcome unknown: ${detail}`);
    this.name = 'RestUnknownOutcomeError';
    this.code = 'rest_unknown_outcome';
    this.unknownOutcome = unknownOutcome;
    this.retryable = false;
  }
}

/** The REST listener could not be reached: nothing was sent. */
class RestNotSentError extends Error {
  constructor(detail) {
    super(`REST connection failed, nothing was sent: ${detail}`);
    this.name = 'RestNotSentError';
    this.code = 'rest_not_sent';
    this.retryable = true;
    this.unknownOutcome = false;
  }
}

/**
 * The caller's `AbortSignal` fired. The client stops waiting; a request already
 * sent still runs on the server (`unknownOutcome` for a write). `name` is
 * `AbortError`, as for `fetch`.
 */
class ShamirAbortError extends Error {
  constructor(reason, unknownOutcome) {
    super('the call was aborted by its AbortSignal');
    this.name = 'AbortError';
    this.code = 'aborted';
    this.retryable = false;
    this.reason = reason;
    this.unknownOutcome = unknownOutcome;
  }
}

/** The server closed a login where a reply was due: it refuses and throttles without a body. */
class LoginRefusedError extends Error {
  constructor(stage) {
    super(`login refused ${stage}: the server closed the connection. It throttles logins `
      + 'by rate, locks out repeated failures and limits the sessions of an account');
    this.name = 'LoginRefusedError';
    this.code = 'login_refused';
    this.retryable = stage === 'before the challenge';
  }
}

class ChallengeLayoutError extends Error {
  constructor(detail) {
    super(detail);
    this.name = 'ChallengeLayoutError';
    this.code = 'challenge_layout';
  }
}

/** This client logged out: the session is over. Log in again for a new one. */
class LoggedOutError extends Error {
  constructor() {
    super('logged out: this session has ended; log in again');
    this.name = 'LoggedOutError';
    this.code = 'logged_out';
    this.retryable = false;
  }
}

/** Session-layer authentication failed; `code` names the check. */
class SessionAuthError extends Error {
  constructor(code, detail) {
    super(`session auth failed (${code}): ${detail}`);
    this.name = 'SessionAuthError';
    this.code = code;
  }
}

/** The REST session cannot be configured as asked. */
class RestConfigError extends Error {
  constructor(detail) {
    super(`invalid REST config: ${detail}`);
    this.name = 'RestConfigError';
    this.code = 'invalid_rest_config';
    this.retryable = false;
  }
}

/**
 * The server and this client share no query-language major, or the server
 * announced none: the connection failed before the first request.
 * `serverMin` and `serverMax` are `null` where the server sent no range
 * (legacy scalar or nothing). Never retryable against the same server.
 */
class QueryVersionIncompatibleError extends Error {
  constructor(clientMin, clientMax, serverMin, serverMax) {
    const range = (min, max) => `${min === null ? 'none' : min}–${max === null ? 'none' : max}`;
    super(`query version incompatible: this client supports ${clientMin}–${clientMax}, `
      + `the server supports ${range(serverMin, serverMax)}`);
    this.name = 'QueryVersionIncompatibleError';
    this.code = 'query_version_incompatible';
    this.retryable = false;
    this.clientMin = clientMin;
    this.clientMax = clientMax;
    this.serverMin = serverMin;
    this.serverMax = serverMax;
  }
}

/** The handshake contexts of the Rust client that are session authentication. */
const SESSION_AUTH_CODES = {
  'activation session identity mismatch': 'activation_mismatch',
  'activation challenge expired': 'challenge_expired',
  'key login grant mismatch': 'grant_mismatch',
  'reconnect binding mismatch': 'reconnect_rejected',
};

const REASONS = [
  [/^client closed$/, () => new ConnectionClosedError('client closed', false)],
  [/^handshake: login refused ([^:]*)/, ([, stage]) => new LoginRefusedError(stage)],
  [/^handshake: (invalid (?:v1 )?challenge layout)$/,
    ([, detail]) => new ChallengeLayoutError(detail)],
  [new RegExp(`^handshake: (${Object.keys(SESSION_AUTH_CODES).join('|')})$`),
    ([, detail]) => new SessionAuthError(SESSION_AUTH_CODES[detail], detail)],
  [/^not sent: (REST authority .*)$/s, ([, detail]) => new RestConfigError(detail)],
  [/^unknown_server:([0-9a-f]{64})$/, ([, pin]) => new UnknownServerError(Buffer.from(pin, 'hex'))],
  [/^password_changed$/, () => new PasswordChangedError()],
  [/^connection_closed:(none|unknown):(.*)$/s,
    ([, lost, cause]) => new ConnectionClosedError(cause, lost === 'unknown')],
  [/^server_error:(none|unknown):(.*)$/s,
    ([, lost, code]) => new ServerEnvelopeError(code, lost === 'unknown')],
  [/^reconnect_required$/, () => new ReconnectRequiredError()],
  [/^server_identity_changed:(pin_mismatch|identity_sig_invalid):([0-9a-f]{64})?:(?:([0-9a-f]{64}):([0-9a-f]{64}):(\d+))?$/,
    ([, reason, presented, previous, next, until]) => new ServerIdentityChangedError(
      reason,
      presented === undefined ? undefined : Buffer.from(presented, 'hex'),
      previous === undefined ? undefined : {
        previousPin: Buffer.from(previous, 'hex'),
        newPin: Buffer.from(next, 'hex'),
        transitionUntilNs: BigInt(until),
      })],
  [/^request_timeout:(none|unknown):(.*)$/s,
    ([, lost, message]) => new RequestTimeoutError(message, lost === 'unknown')],
  [/^connect_timeout:(.*)$/s, ([, message]) => new ConnectTimeoutError('connect', message)],
  [/^handshake_timeout:(.*)$/s, ([, message]) => new ConnectTimeoutError('handshake', message)],
  [/^outcome_unknown:(.*)$/s, ([, message]) => Object.assign(new Error(message), { unknownOutcome: true })],
  [/^rest_status:(none|unknown):(\d+)$/,
    ([, lost, status]) => new RestHttpError(Number(status), lost === 'unknown')],
  [/^rest_unknown_outcome:(none|unknown):(.*)$/s,
    ([, lost, detail]) => new RestUnknownOutcomeError(detail, lost === 'unknown')],
  [/^rest_not_sent:(.*)$/s, ([, detail]) => new RestNotSentError(detail)],
  [/^query_version_incompatible:(\d+):(\d+):(none|\d+):(none|\d+)$/,
    ([, clientMin, clientMax, serverMin, serverMax]) => new QueryVersionIncompatibleError(
      Number(clientMin),
      Number(clientMax),
      serverMin === 'none' ? null : Number(serverMin),
      serverMax === 'none' ? null : Number(serverMax))],
];

/** Why the server ended a live subscription. */
class SubscriptionEndedError extends Error {
  static [Symbol.hasInstance](error) {
    return Error.prototype.isPrototypeOf(error) &&
      error.name === 'SubscriptionEndedError' && error.code === 'subscription_ended';
  }

  constructor(reason) {
    super(reason.kind === 'slow_consumer'
      ? 'server ended the subscription after slow-consumer backpressure'
      : 'server closed the subscription');
    this.name = 'SubscriptionEndedError';
    this.code = 'subscription_ended';
    this.retryable = false;
    this.unknownOutcome = false;
    this.reason = reason;
  }
}

/** The client could not retain every subscription event without losing data. */
class SubscriptionOverflowError extends Error {
  static [Symbol.hasInstance](error) {
    return Error.prototype.isPrototypeOf(error) &&
      error.name === 'SubscriptionOverflowError' && error.code === 'subscription_overflow';
  }

  constructor(maxQueuedEvents) {
    super(`subscription queue limit ${maxQueuedEvents} exceeded; reconcile the subscription before resubscribing`);
    this.name = 'SubscriptionOverflowError';
    this.code = 'subscription_overflow';
    this.retryable = false;
    this.unknownOutcome = false;
    this.maxQueuedEvents = maxQueuedEvents;
  }
}
function typedError(error) {
  if (!(error instanceof Error)) return error;
  for (const [pattern, build] of REASONS) {
    const match = pattern.exec(error.message);
    if (match !== null) return build(match);
  }
  return error;
}

async function typed(pending) {
  try {
    return await pending;
  } catch (error) {
    throw typedError(error);
  }
}

module.exports = {
  errorClasses: {
    UnknownServerError,
    PasswordChangedError,
    ConnectionClosedError,
    ServerEnvelopeError,
    ReconnectRequiredError,
    ServerIdentityChangedError,
    RequestTimeoutError,
    ConnectTimeoutError,
    RestHttpError,
    RestUnknownOutcomeError,
    RestNotSentError,
    ShamirAbortError,
    ShamirTimeoutError,
    LoginRefusedError,
    ChallengeLayoutError,
    LoggedOutError,
    SessionAuthError,
    RestConfigError,
    QueryVersionIncompatibleError,
    SubscriptionEndedError,
    SubscriptionOverflowError,
    // The names `@shamir/client` gives the same conditions.
    ConnectionLostError: ConnectionClosedError,
    ShamirServerError: ServerEnvelopeError,
    HandshakeVersionMismatchError: LoginRefusedError,
  },
  typed,
  typedError,
};
