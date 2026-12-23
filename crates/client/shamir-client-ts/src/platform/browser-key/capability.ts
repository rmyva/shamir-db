/**
 * Capability detection for the browser key layer: a REAL feature test of
 * Ed25519 generation (non-extractable), signing and an IndexedDB round trip.
 * Never throws for unsupported environments; returns a typed union.
 */

import { isNonExtractablePrivateKey } from './types.js';
import type {
  BrowserKeyEnvironment,
  BrowserKeySupport,
} from './types.js';

/** Safely resolve the injected or global Crypto (may be absent). */
export function defaultCrypto(env: BrowserKeyEnvironment): Crypto | undefined {
  if (env.crypto !== undefined) return env.crypto;
  try {
    if (typeof globalThis !== 'undefined') {
      const g = globalThis as { crypto?: Crypto };
      if (g.crypto !== undefined && g.crypto.subtle !== undefined) return g.crypto;
    }
  } catch {
    // ignore probing errors
  }
  return undefined;
}

/** Safely resolve the injected or global IDBFactory (may be absent). */
export function defaultIndexedDb(env: BrowserKeyEnvironment): IDBFactory | undefined {
  if (env.indexedDB !== undefined) return env.indexedDB;
  try {
    if (typeof globalThis !== 'undefined') {
      const g = globalThis as { indexedDB?: IDBFactory };
      if (g.indexedDB !== undefined) return g.indexedDB;
    }
  } catch {
    // ignore probing errors
  }
  return undefined;
}

function failure(code: Extract<BrowserKeySupport, { ok: false }>['code'], message: string): BrowserKeySupport {
  return { ok: false, code, message };
}

function toBytes(raw: ArrayBuffer | ArrayBufferView): Uint8Array {
  const view = raw instanceof ArrayBuffer ? new Uint8Array(raw) : new Uint8Array(raw.buffer, raw.byteOffset, raw.byteLength);
  const out = new Uint8Array(view.length);
  out.set(view);
  return out;
}

/** Open a temporary IDB database, creating a 'keys' object store. */
function idbOpen(db: IDBFactory, name: string, onCreate: () => void): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    const req = db.open(name, 1);
    req.onupgradeneeded = () => {
      onCreate();
      req.result.createObjectStore('keys');
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error ?? new Error('idb open failed'));
    req.onblocked = () => reject(new Error('idb open blocked'));
  });
}

function idbRequest<T>(req: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error ?? new Error('idb request failed'));
  });
}

/** Delete a database, resolving on success, error or blocked event. */
function idbDelete(db: IDBFactory, name: string): Promise<void> {
  return new Promise((resolve) => {
    const req = db.deleteDatabase(name);
    req.onsuccess = () => resolve();
    req.onerror = () => resolve();
    req.onblocked = () => resolve();
  });
}

/** 16 random hex characters from the provided crypto. */
function randomHex16(crypto: Crypto): string {
  const bytes = crypto.getRandomValues(new Uint8Array(8));
  let out = '';
  for (const b of bytes) out += b.toString(16).padStart(2, '0');
  return out;
}

const PROBE = new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8]);

/**
 * Run the full browser-key feature test. Returns `{ok: true}` only if
 * non-extractable Ed25519 generation, signing, verification and an
 * IndexedDB structured-clone round trip all succeed.
 *
 * The round trip runs in a database of its own with a random name;
 * `env.databaseName` is never touched.
 */
export async function detectBrowserKeySupport(env: BrowserKeyEnvironment = {}): Promise<BrowserKeySupport> {
  // 1. WebCrypto availability and required functions.
  const resolvedCrypto = defaultCrypto(env);
  if (resolvedCrypto === undefined) {
    return failure('webcrypto_unavailable', 'WebCrypto SubtleCrypto is unavailable');
  }
  const crypto = resolvedCrypto;
  const subtle = crypto.subtle;
  if (
    subtle === undefined ||
    typeof subtle.generateKey !== 'function' ||
    typeof subtle.exportKey !== 'function' ||
    typeof subtle.sign !== 'function' ||
    typeof subtle.verify !== 'function' ||
    typeof subtle.importKey !== 'function'
  ) {
    return failure('webcrypto_unavailable', 'WebCrypto SubtleCrypto is unavailable');
  }

  // 2-5. Real Ed25519 generation + signing test.
  let pair: CryptoKeyPair;
  try {
    pair = (await subtle.generateKey({ name: 'Ed25519' }, false, ['sign', 'verify'])) as CryptoKeyPair;
  } catch {
    return failure('ed25519_unsupported', 'Ed25519 key generation is unsupported');
  }
  const priv = pair.privateKey;
  const pub = pair.publicKey;
  if (priv.extractable !== false) {
    return failure('nonextractable_not_enforced', 'WebCrypto refused to create a non-extractable key');
  }
  let publicKeyRaw: Uint8Array;
  try {
    const raw = toBytes(await subtle.exportKey('raw', pub));
    if (raw.length !== 32) {
      return failure('ed25519_unsupported', 'Ed25519 public key export must be 32 bytes');
    }
    publicKeyRaw = raw;
  } catch {
    return failure('ed25519_unsupported', 'Ed25519 public key export failed');
  }
  let signature: Uint8Array;
  try {
    const sig = toBytes(await subtle.sign('Ed25519', priv, PROBE));
    if (sig.length !== 64) {
      return failure('signing_failed', 'Ed25519 signing must produce 64 bytes');
    }
    const ok = await subtle.verify('Ed25519', pub, sig, PROBE);
    if (ok !== true) {
      return failure('signing_failed', 'Ed25519 signature verification failed');
    }
    signature = sig;
  } catch {
    return failure('signing_failed', 'Ed25519 signing failed');
  }

  // 6. IndexedDB availability.
  const db = defaultIndexedDb(env);
  if (db === undefined) {
    return failure('indexeddb_unavailable', 'IndexedDB is unavailable in this browser');
  }

  // 7. IndexedDB round trip with a temporary database, deleted only if
  // this call created it.
  const name = `shamir-key-feature-test-${randomHex16(crypto)}`;
  let conn: IDBDatabase | undefined;
  let created = false;
  try {
    conn = await idbOpen(db, name, () => {
      created = true;
    });
    const tx = conn.transaction('keys', 'readwrite');
    const store = tx.objectStore('keys');
    await idbRequest(store.put({ privateKey: priv, publicKey: pub, publicKeyRaw }, 'probe'));
    const back = await idbRequest<{ privateKey: CryptoKey; publicKey: CryptoKey; publicKeyRaw: Uint8Array }>(
      store.get('probe') as IDBRequest<{ privateKey: CryptoKey; publicKey: CryptoKey; publicKeyRaw: Uint8Array }>,
    );
    await new Promise<void>((resolve, reject) => {
      tx.oncomplete = () => resolve();
      tx.onerror = () => reject(tx.error ?? new Error('idb transaction failed'));
      tx.onabort = () => reject(tx.error ?? new Error('idb transaction aborted'));
    });
    if (back === undefined || back.privateKey === undefined) {
      return failure('indexeddb_roundtrip_failed', 'IndexedDB key round trip failed');
    }
    const stored = back.privateKey;
    if (!isNonExtractablePrivateKey(stored)) {
      return failure('indexeddb_roundtrip_failed', 'IndexedDB key round trip failed');
    }
    const sig2 = toBytes(await subtle.sign('Ed25519', stored, PROBE));
    if (sig2.length !== 64) {
      return failure('indexeddb_roundtrip_failed', 'IndexedDB key round trip failed');
    }
    for (let i = 0; i < 64; i++) {
      if (sig2[i] !== signature[i]) {
        return failure('indexeddb_roundtrip_failed', 'IndexedDB key round trip failed');
      }
    }
    const verified = await subtle.verify('Ed25519', pub, sig2, PROBE);
    if (verified !== true) {
      return failure('indexeddb_roundtrip_failed', 'IndexedDB key round trip failed');
    }
    return { ok: true, algorithm: 'Ed25519', nonExtractable: true, indexedDb: true };
  } catch {
    return failure('indexeddb_roundtrip_failed', 'IndexedDB key round trip failed');
  } finally {
    // Cleanup never masks the earlier result.
    try {
      conn?.close();
    } catch {
      // ignore
    }
    try {
      if (created) await idbDelete(db, name);
    } catch {
      // ignore
    }
  }
}
