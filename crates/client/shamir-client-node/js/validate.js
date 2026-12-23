// Argument validation and byte normalisation. Messages never include input
// values: they may be secrets (privateKey, password, caPem).

'use strict';

const MAX_U64 = (1n << 64n) - 1n;

function isBytes(value) {
  return Buffer.isBuffer(value) || value instanceof Uint8Array;
}

function requireObject(options) {
  if (options === null || typeof options !== 'object' || Array.isArray(options)) {
    throw new TypeError('options must be an object');
  }
}

function requireString(options, key) {
  if (typeof options[key] !== 'string') throw new TypeError(`${key} must be a string`);
}

function requireText(value, name) {
  if (typeof value !== 'string') throw new TypeError(`${name} must be a string`);
}

/** A `u64` given as a bigint or a safe integer. */
function toU64(value, name) {
  if (typeof value !== 'bigint' && !Number.isSafeInteger(value)) {
    throw new TypeError(`${name} must be a bigint or a safe integer`);
  }
  const wide = BigInt(value);
  if (wide < 0n || wide > MAX_U64) throw new RangeError(`${name} must be an unsigned 64-bit integer`);
  return wide;
}

// Convert a non-Buffer Uint8Array view to a Buffer over the same memory.
function toBuffer(v) {
  return Buffer.isBuffer(v) ? v : Buffer.from(v.buffer, v.byteOffset, v.byteLength);
}

// Return `options` itself unless a byte field needs normalising, in which case
// return a shallow copy with those fields converted (inputs are validated).
function normaliseBytes(options, keys) {
  let out = options;
  for (const key of keys) {
    const v = options[key];
    if (v != null && !Buffer.isBuffer(v) && v instanceof Uint8Array) {
      if (out === options) out = { ...options };
      out[key] = toBuffer(v);
    }
  }
  return out;
}

function optionalString(options, key) {
  if (options[key] != null && typeof options[key] !== 'string') {
    throw new TypeError(`${key} must be a string`);
  }
}

function validateOptionalPin(options) {
  if (options.trustedPin != null &&
      (!isBytes(options.trustedPin) || options.trustedPin.length !== 32)) {
    throw new TypeError('trustedPin must be 32 bytes');
  }
}

function validateCredentials(options) {
  requireObject(options);
  requireString(options, 'username');
  requireString(options, 'password');
  validateOptionalPin(options);
}

function validateConnect(options) {
  validateCredentials(options);
  requireString(options, 'host');
  if (!Number.isInteger(options.port)) throw new TypeError('port must be an integer');
}

function validateConnectTls(options) {
  validateConnect(options);
  requireString(options, 'serverName');
}

function validateConnectLocal(options) {
  validateCredentials(options);
  requireString(options, 'addr');
  const t = options.handshakeTimeoutMs;
  if (t != null && (!Number.isInteger(t) || t < 0 || t > 0xffffffff)) {
    throw new TypeError('handshakeTimeoutMs must be a non-negative integer');
  }
}

function requirePin(options) {
  if (!isBytes(options.trustedPin) || options.trustedPin.length !== 32) {
    throw new TypeError('trustedPin must be 32 bytes');
  }
}

/** The seed, or the public key of a signer and its `sign`. */
function validateCredentialKey({ privateKey, publicKey, sign }) {
  if (sign == null && publicKey == null) {
    if (!isBytes(privateKey) || privateKey.length !== 32) {
      throw new TypeError('privateKey must be 32 bytes');
    }
    return;
  }
  if (privateKey != null) throw new TypeError('give privateKey, or publicKey and sign, not both');
  if (typeof sign !== 'function') throw new TypeError('sign must be a function');
  if (!isBytes(publicKey) || publicKey.length !== 32) {
    throw new TypeError('publicKey must be 32 bytes');
  }
}

function validateKey(options) {
  requireObject(options);
  requireString(options, 'username');
  requireString(options, 'kid');
  validateCredentialKey(options);
  requirePin(options);
}

function validateEndpoint(options) {
  requireObject(options);
  requireString(options, 'host');
  if (!Number.isInteger(options.port)) throw new TypeError('port must be an integer');
}

function validateConnectKeyPlain(options) {
  validateKey(options);
  validateEndpoint(options);
  optionalString(options, 'authority');
}

function validateConnectKey(options) {
  validateConnectKeyPlain(options);
  requireString(options, 'serverName');
}

function validateConnectKeyLocal(options) {
  validateKey(options);
  requireString(options, 'addr');
  optionalString(options, 'authority');
}

function validateReconnect(options) {
  validateEndpoint(options);
  requireString(options, 'serverName');
}

function validateReconnectLocal(options) {
  requireObject(options);
  requireString(options, 'addr');
}

function validateConnectBrowser(options) {
  validateConnectTls(options);
  requireString(options, 'origin');
  optionalString(options, 'caPem');
}

function validateConnectKeyBrowser(options) {
  validateConnectKey(options);
  requireString(options, 'origin');
  optionalString(options, 'caPem');
}

function validateReconnectBrowser(options) {
  validateReconnect(options);
  optionalString(options, 'caPem');
}

// Refused before native: nothing is sent without an explicit key choice.
function validateChangePassword(oldPassword, newPassword, activeKeys) {
  if (typeof oldPassword !== 'string') throw new TypeError('oldPassword must be a string');
  if (typeof newPassword !== 'string') throw new TypeError('newPassword must be a string');
  if (activeKeys !== 'keep_active' && activeKeys !== 'revoke_all') {
    throw new TypeError(
      "changePassword requires activeKeys: 'keep_active' (the login keys stay usable) " +
        "or 'revoke_all' (every login key is revoked); there is no default",
    );
  }
}

module.exports = {
  isBytes,
  requireObject,
  requireText,
  optionalString,
  toU64,
  toBuffer,
  normaliseBytes,
  validateConnect,
  validateConnectTls,
  validateConnectLocal,
  validateEndpoint,
  validateConnectKey,
  validateConnectKeyPlain,
  validateConnectKeyLocal,
  validateConnectKeyBrowser,
  validateReconnect,
  validateReconnectLocal,
  validateReconnectBrowser,
  validateConnectBrowser,
  validateChangePassword,
};
