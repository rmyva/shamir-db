/**
 * Response decoders for auth-key administration (DbResponse ids 28-31).
 * Mirrors `src/core/builders/admin/activity/decode.ts`.
 *
 * PLATFORM-AGNOSTIC.
 */

import type {
  AuthKeyAdded,
  AuthKeyEnrollmentChallenge,
  AuthKeyRevoked,
  AuthKeyView,
  AuthKeysListed,
} from './model.js';
import { AUTH_KEY_ALGORITHM_ED25519 } from './model.js';

/** Malformed or unexpected server reply. */
export class AuthKeyProtocolError extends Error {
  readonly retryable = false;

  constructor(
    readonly code: 'unexpected_response' | 'shape_mismatch',
    message: string,
  ) {
    super(message);
    this.name = 'AuthKeyProtocolError';
    Object.setPrototypeOf(this, AuthKeyProtocolError.prototype);
  }
}

function mismatch(field: string): never {
  throw new AuthKeyProtocolError('shape_mismatch', `invalid auth key response ${field}`);
}

function isRecord(value: unknown): value is Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false;
  const prototype: unknown = Object.getPrototypeOf(value);
  return prototype === Object.prototype || prototype === null;
}

function record(value: unknown, field: string): Record<string, unknown> {
  if (!isRecord(value)) mismatch(field);
  return value;
}

function own(source: Record<string, unknown>, field: string): unknown {
  return Object.hasOwn(source, field) ? source[field] : undefined;
}

function text(value: unknown, field: string): string {
  if (typeof value !== 'string') mismatch(field);
  return value;
}

function optionalText(value: unknown, field: string): string | null {
  if (value === undefined || value === null) return null;
  return text(value, field);
}

function bytes(value: unknown, field: string): Uint8Array {
  if (!(value instanceof Uint8Array)) mismatch(field);
  return value;
}

function u64(value: unknown, field: string): bigint {
  if (typeof value === 'number' && Number.isSafeInteger(value) && value >= 0) return BigInt(value);
  if (typeof value === 'bigint' && value >= 0n && value <= 0xffffffffffffffffn) return value;
  return mismatch(field);
}

function algorithm(value: unknown, field: string): 'ed25519' {
  if (value !== AUTH_KEY_ALGORITHM_ED25519) mismatch(field);
  return value;
}

/** Projects exactly the 8 Rust `AuthKeyView` fields; drops extra fields. */
export function decodeAuthKeyView(value: unknown): AuthKeyView {
  const view = record(value, 'key view');
  return {
    kid: text(own(view, 'kid'), 'kid'),
    algorithm: algorithm(own(view, 'algorithm'), 'algorithm'),
    public_key: bytes(own(view, 'public_key'), 'public_key'),
    fingerprint: text(own(view, 'fingerprint'), 'fingerprint'),
    label: text(own(view, 'label'), 'label'),
    created_at_ns: u64(own(view, 'created_at_ns'), 'created_at_ns'),
    revoked_at_ns: own(view, 'revoked_at_ns') === null ? null : u64(own(view, 'revoked_at_ns'), 'revoked_at_ns'),
    credential_version: u64(own(view, 'credential_version'), 'credential_version'),
  };
}

export function decodeAuthKeysListed(value: unknown): AuthKeysListed {
  const source = record(value, 'auth_keys_listed');
  const keys = own(source, 'keys');
  if (!Array.isArray(keys)) mismatch('keys');
  const result: AuthKeysListed = { keys: [], user: optionalText(own(source, 'user'), 'user') };
  for (const key of keys) result.keys.push(decodeAuthKeyView(key));
  return result;
}

export function decodeAuthKeyEnrollmentChallenge(value: unknown): AuthKeyEnrollmentChallenge {
  const source = record(value, 'auth_key_enrollment_challenge');
  return {
    challenge_id: text(own(source, 'challenge_id'), 'challenge_id'),
    nonce: bytes(own(source, 'nonce'), 'nonce'),
    expires_at_ns: u64(own(source, 'expires_at_ns'), 'expires_at_ns'),
    user: optionalText(own(source, 'user'), 'user'),
  };
}

export function decodeAuthKeyAdded(value: unknown): AuthKeyAdded {
  const source = record(value, 'auth_key_added');
  return {
    key: decodeAuthKeyView(own(source, 'key')),
    user: optionalText(own(source, 'user'), 'user'),
  };
}

export function decodeAuthKeyRevoked(value: unknown): AuthKeyRevoked {
  const source = record(value, 'auth_key_revoked');
  return {
    kid: text(own(source, 'kid'), 'kid'),
    user: optionalText(own(source, 'user'), 'user'),
  };
}
