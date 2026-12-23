/**
 * The non-extractable WebCrypto Ed25519 credential and its generation /
 * loading entry points. The private CryptoKey is never exposed and never
 * serialized; unsupported environments return explicit typed failures so the
 * caller can fall back to password login deliberately.
 */

import type { Ed25519KeyHandle } from '../../session-wire/credential.js';
import { defaultCrypto, defaultIndexedDb, detectBrowserKeySupport } from './capability.js';
import {
  loadStoredBrowserCredential,
  saveBrowserCredential,
  type BrowserKeyStoreOptions,
} from './store.js';
import type {
  BrowserCredentialRecord,
  BrowserCredentialResult,
  BrowserKeyCredential,
  BrowserKeyEnvironment,
} from './types.js';

const ED25519_PUBLIC_BYTES = 32;
const ED25519_SIGNATURE_BYTES = 64;

/** Non-extractable WebCrypto Ed25519 credential. */
export class WebCryptoEd25519Credential implements BrowserKeyCredential {
  readonly id: string;
  readonly algorithm: 'Ed25519';
  readonly publicKey: Uint8Array;
  readonly synchronous = false;
  readonly #privateKey: CryptoKey;
  readonly #createdAtNs: bigint;

  constructor(id: string, publicKey: Uint8Array, privateKey: CryptoKey, createdAtNs: bigint) {
    this.id = id;
    this.algorithm = 'Ed25519';
    this.publicKey = new Uint8Array(publicKey);
    if (this.publicKey.length !== ED25519_PUBLIC_BYTES) {
      throw new RangeError('ed25519 public key must be 32 bytes');
    }
    if (privateKey.extractable !== false) {
      throw new Error('refusing to use an extractable key');
    }
    this.#privateKey = privateKey;
    this.#createdAtNs = createdAtNs;
  }

  /** Metadata record (no private keys). */
  record(): BrowserCredentialRecord {
    return {
      id: this.id,
      algorithm: this.algorithm,
      publicKey: new Uint8Array(this.publicKey),
      createdAtNs: this.#createdAtNs,
    };
  }

  /** The non-extractable private CryptoKey (storage layer only). */
  privateKey(): CryptoKey {
    return this.#privateKey;
  }

  /** 64-byte Ed25519 signature over `message` via subtle.sign. */
  async sign(message: Uint8Array): Promise<Uint8Array> {
    const resolved = defaultCrypto({});
    if (resolved === undefined || resolved.subtle === undefined) throw new Error('WebCrypto SubtleCrypto is unavailable');
    const subtle = resolved.subtle;
    if (this.#privateKey.extractable !== false) {
      throw new Error('refusing to use an extractable key');
    }
    const sig = new Uint8Array(await subtle.sign('Ed25519', this.#privateKey, message));
    if (sig.length !== ED25519_SIGNATURE_BYTES) {
      throw new Error('ed25519 signature must be 64 bytes');
    }
    return sig;
  }

  toString(): string {
    return 'BrowserKeyCredential(<REDACTED>)';
  }

  toJSON(): string {
    return '<REDACTED>';
  }
}

/** Random 16-hex-character suffix from the environment crypto. */
function randomHex16(crypto: Crypto): string {
  const bytes = crypto.getRandomValues(new Uint8Array(8));
  let out = '';
  for (const b of bytes) out += b.toString(16).padStart(2, '0');
  return out;
}

function failure(
  code: Extract<BrowserCredentialResult, { ok: false }>['code'],
  message: string,
): BrowserCredentialResult {
  return { ok: false, code, message };
}

/**
 * Feature-test the environment, then generate a fresh non-extractable
 * Ed25519 keypair and persist it in IndexedDB. On any unsupported feature
 * the typed failure is returned unchanged; nothing is generated or stored.
 */
export async function generateBrowserKeyCredential(
  env: BrowserKeyEnvironment & { readonly id?: string },
): Promise<BrowserCredentialResult> {
  const support = await detectBrowserKeySupport(env);
  if (!support.ok) return failure(support.code, support.message);
  const crypto = defaultCrypto(env)!;
  const subtle = crypto.subtle;
  try {
    const pair = (await subtle.generateKey({ name: 'Ed25519' }, false, ['sign', 'verify'])) as CryptoKeyPair;
    if (pair.privateKey.extractable !== false) {
      return failure('nonextractable_not_enforced', 'WebCrypto refused to create a non-extractable key');
    }
    const raw = new Uint8Array(await subtle.exportKey('raw', pair.publicKey));
    if (raw.length !== ED25519_PUBLIC_BYTES) {
      return failure('ed25519_unsupported', 'Ed25519 public key export must be 32 bytes');
    }
    const id = env.id ?? `key-${randomHex16(crypto)}`;
    const options: BrowserKeyStoreOptions = {
      databaseName: env.databaseName,
      crypto: env.crypto,
      indexedDB: env.indexedDB,
    };
    const record = await saveBrowserCredential(id, { privateKey: pair.privateKey, publicKeyRaw: raw }, options);
    const credential = new WebCryptoEd25519Credential(record.id, record.publicKey, pair.privateKey, record.createdAtNs);
    return { ok: true, credential, record };
  } catch {
    return failure('store_failed', 'failed to persist browser credential');
  }
}

/**
 * Load a stored credential by id. No generation happens here; a missing
 * record or unavailable platform yields a typed failure.
 */
export async function loadBrowserKeyCredential(
  id: string,
  env: BrowserKeyEnvironment = {},
): Promise<BrowserCredentialResult> {
  const crypto = defaultCrypto(env);
  if (crypto === undefined || crypto.subtle === undefined) {
    return failure('webcrypto_unavailable', 'WebCrypto SubtleCrypto is unavailable');
  }
  if (defaultIndexedDb(env) === undefined) {
    return failure('indexeddb_unavailable', 'IndexedDB is unavailable in this browser');
  }
  const options: BrowserKeyStoreOptions = {
    databaseName: env.databaseName,
    crypto: env.crypto,
    indexedDB: env.indexedDB,
  };
  try {
    const stored = await loadStoredBrowserCredential(id, options);
    if (stored === undefined) {
      return failure('not_found', 'no stored browser credential');
    }
    const credential = new WebCryptoEd25519Credential(
      stored.id,
      stored.publicKeyRaw,
      stored.privateKey,
      stored.createdAtNs,
    );
    return { ok: true, credential, record: credential.record() };
  } catch {
    return failure('store_failed', 'failed to load browser credential');
  }
}

/** Delete a stored credential by id. */
export async function deleteBrowserKeyCredential(
  id: string,
  env: BrowserKeyEnvironment = {},
): Promise<boolean> {
  const { deleteBrowserCredential } = await import('./store.js');
  return deleteBrowserCredential(id, {
    databaseName: env.databaseName,
    crypto: env.crypto,
    indexedDB: env.indexedDB,
  });
}

/** List stored credential records (metadata only, sorted by id). */
export async function listBrowserKeyCredentials(
  env: BrowserKeyEnvironment = {},
): Promise<BrowserCredentialRecord[]> {
  const { listBrowserCredentials } = await import('./store.js');
  return listBrowserCredentials({
    databaseName: env.databaseName,
    crypto: env.crypto,
    indexedDB: env.indexedDB,
  });
}

/** The credential itself already satisfies `Ed25519KeyHandle`. */
export function browserKeyCredentialSigner(credential: BrowserKeyCredential): Ed25519KeyHandle {
  return credential;
}
