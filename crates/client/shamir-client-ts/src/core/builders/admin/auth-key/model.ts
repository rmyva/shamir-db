/**
 * Auth-key administration model — mirrors
 * `crates/query/shamir-query-types/src/security/auth/auth_key/` and the
 * `db_message.rs` ids 28-31 (`list_auth_keys`, `begin_auth_key_enrollment`,
 * `add_auth_key`, `revoke_auth_key`).
 *
 * PLATFORM-AGNOSTIC.
 */

export type AuthKeyAlgorithm = 'ed25519';

/**
 * What a password change does to the account's active login keys (Rust
 * `ActiveKeysChoice`). Mandatory: there is no default.
 */
export type ActiveKeysChoice = 'keep_active' | 'revoke_all';

export const AUTH_KEY_ALGORITHM_ED25519: AuthKeyAlgorithm = 'ed25519';
/** Max UTF-8 bytes for a key label (server-side `AuthKeyLabel` limit). */
export const MAX_AUTH_KEY_LABEL_BYTES = 128;
/** Max bytes for a key id. */
export const MAX_AUTH_KEY_KID_BYTES = 64;
export const ED25519_PUBLIC_KEY_BYTES = 32;
export const ED25519_SIGNATURE_BYTES = 64;

/** Client view of one stored auth key (Rust `AuthKeyView`). */
export interface AuthKeyView {
  kid: string;
  algorithm: AuthKeyAlgorithm;
  public_key: Uint8Array;
  fingerprint: string;
  label: string;
  created_at_ns: bigint;
  revoked_at_ns: bigint | null;
  credential_version: bigint;
}

/** Common `forUser` targeting (admin-only delegation). */
export interface AuthKeyListOptions {
  forUser?: string;
}

export interface AuthKeyEnrollmentOptions extends AuthKeyListOptions {
  algorithm?: AuthKeyAlgorithm;
}

export interface AuthKeyAddOptions extends AuthKeyListOptions {}

export interface AuthKeyRevokeOptions extends AuthKeyListOptions {}

// ── Request ops (DbRequest ids 28-31) ───────────────────────────────

export interface ListAuthKeysOp {
  op: 'list_auth_keys';
  for_user: string | null;
}

export interface BeginAuthKeyEnrollmentOp {
  op: 'begin_auth_key_enrollment';
  for_user: string | null;
  algorithm: AuthKeyAlgorithm;
  public_key: Uint8Array;
  label: string;
}

export interface AddAuthKeyOp {
  op: 'add_auth_key';
  for_user: string | null;
  challenge_id: string;
  public_key: Uint8Array;
  signature: Uint8Array;
}

export interface RevokeAuthKeyOp {
  op: 'revoke_auth_key';
  for_user: string | null;
  kid: string;
}

export type AuthKeyAdminOp =
  | ListAuthKeysOp
  | BeginAuthKeyEnrollmentOp
  | AddAuthKeyOp
  | RevokeAuthKeyOp;

// ── Responses ───────────────────────────────────────────────────────

export interface AuthKeysListed {
  keys: AuthKeyView[];
  /** Stored account name; null when the server does not provide it. */
  user: string | null;
}

export interface AuthKeyEnrollmentChallenge {
  challenge_id: string;
  nonce: Uint8Array;
  expires_at_ns: bigint;
  /** Stored account name; null when the server does not provide it. */
  user: string | null;
}

export interface AuthKeyAdded {
  key: AuthKeyView;
  /** Stored account name; null when the server does not provide it. */
  user: string | null;
}

export interface AuthKeyRevoked {
  kid: string;
  /** Stored account name; null when the server does not provide it. */
  user: string | null;
}
