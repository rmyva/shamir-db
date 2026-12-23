/**
 * Send helpers for auth-key administration — build, send over the session's
 * `sendDbRequest` path, verify the response kind, and decode.
 *
 * PLATFORM-AGNOSTIC.
 */

import type {
  AuthKeyAdded,
  AuthKeyAddOptions,
  AuthKeyEnrollmentChallenge,
  AuthKeyEnrollmentOptions,
  AuthKeyListOptions,
  AuthKeyRevoked,
  AuthKeyRevokeOptions,
  AuthKeysListed,
} from './model.js';
import {
  AuthKeyProtocolError,
  decodeAuthKeyAdded,
  decodeAuthKeyEnrollmentChallenge,
  decodeAuthKeyRevoked,
  decodeAuthKeysListed,
} from './decode.js';
import {
  addAuthKey,
  assertEd25519PublicKey,
  assertEd25519Signature,
  beginAuthKeyEnrollment,
  listAuthKeys,
  revokeAuthKey,
} from './wire.js';

/** Minimal send surface (same shape as `ShamirClient.sendDbRequest`). */
export type AuthKeySend = (req: object) => Promise<Record<string, unknown>>;

function unexpected(operation: string, kind: unknown): never {
  throw new AuthKeyProtocolError('unexpected_response', `unexpected DbResponse kind for ${operation}: ${String(kind)}`);
}

export async function sendListAuthKeys(send: AuthKeySend, options?: AuthKeyListOptions): Promise<AuthKeysListed> {
  const response = await send(listAuthKeys(options));
  if (response['kind'] !== 'auth_keys_listed') unexpected('list_auth_keys', response['kind']);
  return decodeAuthKeysListed(response);
}

export async function sendBeginAuthKeyEnrollment(
  send: AuthKeySend,
  publicKey: Uint8Array,
  label: string,
  options?: AuthKeyEnrollmentOptions,
): Promise<AuthKeyEnrollmentChallenge> {
  const request = beginAuthKeyEnrollment(publicKey, label, options);
  assertEd25519PublicKey(request.public_key);
  const response = await send(request);
  if (response['kind'] !== 'auth_key_enrollment_challenge') unexpected('begin_auth_key_enrollment', response['kind']);
  return decodeAuthKeyEnrollmentChallenge(response);
}

export async function sendAddAuthKey(
  send: AuthKeySend,
  challengeId: string,
  publicKey: Uint8Array,
  signature: Uint8Array,
  options?: AuthKeyAddOptions,
): Promise<AuthKeyAdded> {
  const request = addAuthKey(challengeId, publicKey, signature, options);
  assertEd25519PublicKey(request.public_key);
  assertEd25519Signature(request.signature);
  const response = await send(request);
  if (response['kind'] !== 'auth_key_added') unexpected('add_auth_key', response['kind']);
  return decodeAuthKeyAdded(response);
}

export async function sendRevokeAuthKey(send: AuthKeySend, kid: string, options?: AuthKeyRevokeOptions): Promise<AuthKeyRevoked> {
  const response = await send(revokeAuthKey(kid, options));
  if (response['kind'] !== 'auth_key_revoked') unexpected('revoke_auth_key', response['kind']);
  return decodeAuthKeyRevoked(response);
}
