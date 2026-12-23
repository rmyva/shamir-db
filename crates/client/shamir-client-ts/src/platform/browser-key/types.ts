/**
 * Types for the browser WebCrypto/IndexedDB authentication-key layer.
 *
 * A browser key is a NON-EXTRACTABLE WebCrypto Ed25519 private CryptoKey
 * persisted in IndexedDB. All operations return typed results; unsupported
 * environments yield an explicit failure code so the caller may choose
 * password login instead. Key material never appears in messages.
 */

import type { Ed25519KeyHandle } from '../../session-wire/credential.js';

/** Supported asymmetric algorithm for browser keys. */
export type BrowserKeyAlgorithm = 'Ed25519';

/** Explicit failure codes for the capability test / credential operations. */
export type BrowserKeyUnsupportedCode =
  | 'webcrypto_unavailable'
  | 'ed25519_unsupported'
  | 'nonextractable_not_enforced'
  | 'signing_failed'
  | 'indexeddb_unavailable'
  | 'indexeddb_roundtrip_failed';

/** Result of the real feature test (generation + signing + IDB round trip). */
export type BrowserKeySupport =
  | {
      readonly ok: true;
      readonly algorithm: BrowserKeyAlgorithm;
      readonly nonExtractable: true;
      readonly indexedDb: true;
    }
  | { readonly ok: false; readonly code: BrowserKeyUnsupportedCode; readonly message: string };

/** Injectable environment (WebCrypto / IndexedDB) plus optional DB name. */
export interface BrowserKeyEnvironment {
  readonly crypto?: Crypto;
  readonly indexedDB?: IDBFactory;
  readonly databaseName?: string;
}

/** Runtime check for a non-extractable private CryptoKey-like value. */
export function isNonExtractablePrivateKey(value: unknown): value is CryptoKey {
  return (
    typeof value === 'object' &&
    value !== null &&
    (value as { type?: unknown }).type === 'private' &&
    (value as { extractable?: unknown }).extractable === false
  );
}

/** Metadata-only record of a stored credential (no private keys). */
export interface BrowserCredentialRecord {
  readonly id: string;
  readonly algorithm: BrowserKeyAlgorithm;
  readonly publicKey: Uint8Array;
  readonly createdAtNs: bigint;
}

/** Typed result for credential operations. */
export type BrowserCredentialResult =
  | {
      readonly ok: true;
      readonly credential: BrowserKeyCredential;
      readonly record: BrowserCredentialRecord;
    }
  | {
      readonly ok: false;
      readonly code: BrowserKeyUnsupportedCode | 'not_found' | 'store_failed';
      readonly message: string;
    };

/**
 * Credential backed by a non-extractable private CryptoKey. The private key
 * is never exposed; `sign` always returns a Promise<Uint8Array>.
 */
export interface BrowserKeyCredential extends Ed25519KeyHandle {
  readonly id: string;
  readonly algorithm: BrowserKeyAlgorithm;
  readonly publicKey: Uint8Array;
  readonly synchronous: false;
  /** Metadata record for this credential. */
  record(): BrowserCredentialRecord;
  /** The non-extractable private CryptoKey (for storage layers only). */
  privateKey(): CryptoKey;
  toString(): string;
  toJSON(): string;
}
