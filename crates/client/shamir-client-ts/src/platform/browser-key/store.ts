/**
 * IndexedDB persistence for non-extractable WebCrypto browser credentials.
 * Stored records keep the CryptoKey objects (structured-clone safe in
 * browsers); metadata listings never expose private keys.
 */

import { isNonExtractablePrivateKey } from './types.js';
import type {
  BrowserCredentialRecord,
  BrowserKeyAlgorithm,
  BrowserKeyCredential,
} from './types.js';

/** Default IndexedDB database name. */
const SHAMIR_BROWSER_KEY_DB = 'shamir-auth-keys';
const STORE = 'keys';
const VERSION = 1;

/** Options for the browser key store (injectable for tests). */
export interface BrowserKeyStoreOptions {
  readonly databaseName?: string;
  readonly crypto?: Crypto;
  readonly indexedDB?: IDBFactory;
}

/** Internal stored record shape. */
interface StoredRecord {
  privateKey: CryptoKey;
  publicKey?: CryptoKey;
  algorithm: BrowserKeyAlgorithm;
  publicKeyRaw: Uint8Array;
  createdAtNs: bigint;
}

/** Resolve the injected or global IndexedDB factory (may be absent). */
function storeIndexedDb(options?: BrowserKeyStoreOptions): IDBFactory | undefined {
  if (options?.indexedDB !== undefined) return options.indexedDB;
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

/** Resolve the injected or global Crypto (may be absent). */
function storeCrypto(options?: BrowserKeyStoreOptions): Crypto | undefined {
  if (options?.crypto !== undefined) return options.crypto;
  try {
    if (typeof globalThis !== 'undefined') {
      const g = globalThis as { crypto?: Crypto };
      if (g.crypto !== undefined) return g.crypto;
    }
  } catch {
    // ignore probing errors
  }
  return undefined;
}

/** Cheap availability probe (no key generation, no I/O). */
export function browserKeyStoreAvailable(options?: BrowserKeyStoreOptions): boolean {
  const crypto = storeCrypto(options);
  return (
    crypto !== undefined &&
    crypto.subtle !== undefined &&
    typeof crypto.subtle.generateKey === 'function' &&
    typeof crypto.subtle.sign === 'function' &&
    storeIndexedDb(options) !== undefined
  );
}

/** Promise wrapper for an IDBRequest. */
function request<T>(req: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error ?? new Error('indexeddb request failed'));
  });
}

/** Open the key database, creating the object store on upgrade. */
function openDatabase(options?: BrowserKeyStoreOptions): Promise<IDBDatabase> {
  const factory = storeIndexedDb(options);
  if (factory === undefined) return Promise.reject(new Error('IndexedDB is unavailable'));
  const name = options?.databaseName ?? SHAMIR_BROWSER_KEY_DB;
  return new Promise((resolve, reject) => {
    const req = factory.open(name, VERSION);
    req.onupgradeneeded = () => {
      if (!req.result.objectStoreNames.contains(STORE)) {
        req.result.createObjectStore(STORE);
      }
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error ?? new Error('indexeddb open failed'));
    req.onblocked = () => reject(new Error('indexeddb open blocked'));
  });
}

/** Run `body` in a single readwrite transaction over the key store. */
async function withStore<T>(
  options: BrowserKeyStoreOptions | undefined,
  mode: IDBTransactionMode,
  body: (store: IDBObjectStore) => Promise<T>,
): Promise<T> {
  const db = await openDatabase(options);
  try {
    return await new Promise<T>((resolve, reject) => {
      const tx = db.transaction(STORE, mode);
      const store = tx.objectStore(STORE);
      let result: T;
      body(store)
        .then((r) => {
          result = r;
        })
        .catch(reject);
      tx.oncomplete = () => resolve(result);
      tx.onerror = () => reject(tx.error ?? new Error('indexeddb transaction failed'));
      tx.onabort = () => reject(tx.error ?? new Error('indexeddb transaction aborted'));
    });
  } finally {
    try {
      db.close();
    } catch {
      // ignore
    }
  }
}

/** Persist a freshly generated non-extractable keypair under `id`. */
export async function saveBrowserCredential(
  id: string,
  pair: { privateKey: CryptoKey; publicKey?: CryptoKey; publicKeyRaw: Uint8Array },
  options?: BrowserKeyStoreOptions,
): Promise<BrowserCredentialRecord> {
  if (pair.privateKey.extractable !== false) {
    throw new Error('refusing to persist an extractable key');
  }
  const createdAtNs = BigInt(Date.now()) * 1_000_000n;
  const record: StoredRecord = {
    privateKey: pair.privateKey,
    publicKey: pair.publicKey,
    algorithm: 'Ed25519',
    publicKeyRaw: new Uint8Array(pair.publicKeyRaw),
    createdAtNs,
  };
  await withStore(options, 'readwrite', async (store) => {
    await request(store.put(record, id));
  });
  return { id, algorithm: 'Ed25519', publicKey: new Uint8Array(pair.publicKeyRaw), createdAtNs };
}

/** Load a stored record and validate the private key is non-extractable. */
export async function loadStoredBrowserCredential(
  id: string,
  options?: BrowserKeyStoreOptions,
): Promise<{ id: string; privateKey: CryptoKey; publicKeyRaw: Uint8Array; createdAtNs: bigint } | undefined> {
  const value = await withStore(options, 'readonly', async (store) =>
    request<StoredRecord | undefined>(store.get(id) as IDBRequest<StoredRecord | undefined>),
  );
  if (value === undefined) return undefined;
  if (!isNonExtractablePrivateKey(value.privateKey)) {
    throw new Error('stored record is not a CryptoKey');
  }
  if (value.privateKey.extractable !== false) {
    throw new Error('refusing to use an extractable key');
  }
  return {
    id,
    privateKey: value.privateKey,
    publicKeyRaw: value.publicKeyRaw,
    createdAtNs: value.createdAtNs,
  };
}

/** Reconstruct a credential object from stored key material. */
export async function loadBrowserCredential(
  id: string,
  options?: BrowserKeyStoreOptions,
): Promise<BrowserKeyCredential | undefined> {
  const { WebCryptoEd25519Credential } = await import('./credential.js');
  const stored = await loadStoredBrowserCredential(id, options);
  if (stored === undefined) return undefined;
  return new WebCryptoEd25519Credential(stored.id, stored.publicKeyRaw, stored.privateKey, stored.createdAtNs);
}

/** Metadata-only listing sorted by id. */
export async function listBrowserCredentials(options?: BrowserKeyStoreOptions): Promise<BrowserCredentialRecord[]> {
  const [values, keys] = await withStore(options, 'readonly', async (store) => {
    const v = await request<StoredRecord[]>(store.getAll() as IDBRequest<StoredRecord[]>);
    const k = await request<IDBValidKey[]>(store.getAllKeys() as IDBRequest<IDBValidKey[]>);
    return [v, k] as const;
  });
  const records: BrowserCredentialRecord[] = [];
  for (let i = 0; i < keys.length; i++) {
    const value = values[i];
    const id = keys[i];
    if (value === undefined || typeof id !== 'string') continue;
    records.push({
      id,
      algorithm: value.algorithm,
      publicKey: new Uint8Array(value.publicKeyRaw),
      createdAtNs: value.createdAtNs,
    });
  }
  records.sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
  return records;
}

/** Delete a credential; true if a record existed. A failed delete rejects. */
export async function deleteBrowserCredential(id: string, options?: BrowserKeyStoreOptions): Promise<boolean> {
  return withStore(options, 'readwrite', async (store) => {
    const existed = (await request(store.getKey(id))) !== undefined;
    await request(store.delete(id));
    return existed;
  });
}

/** Delete every stored credential. */
export async function clearBrowserCredentials(options?: BrowserKeyStoreOptions): Promise<void> {
  await withStore(options, 'readwrite', async (store) => {
    await request(store.clear());
  });
}
