/**
 * Minimal ambient declarations for the WebCrypto and IndexedDB globals the
 * browser key layer uses. The package tsconfig has no DOM lib (Node-first),
 * so these describe exactly what the code consumes. Values may be absent at
 * runtime; every access is guarded.
 */

// ── WebCrypto ────────────────────────────────────────────────────────────────

declare interface CryptoKeyPair {
  readonly publicKey: CryptoKey;
  readonly privateKey: CryptoKey;
}

declare interface CryptoKey {
  readonly type: string;
  readonly extractable: boolean;
  readonly algorithm: unknown;
  readonly usages: string[];
}

declare interface SubtleCrypto {
  generateKey(algorithm: { name: string }, extractable: boolean, keyUsages: string[]): Promise<CryptoKeyPair>;
  exportKey(format: string, key: CryptoKey): Promise<ArrayBuffer>;
  importKey(
    format: string,
    key: Uint8Array,
    algorithm: { name: string },
    extractable: boolean,
    keyUsages: string[],
  ): Promise<CryptoKey>;
  sign(algorithm: string, key: CryptoKey, data: Uint8Array): Promise<ArrayBuffer>;
  verify(algorithm: string, key: CryptoKey, signature: Uint8Array, data: Uint8Array): Promise<boolean>;
}

declare interface Crypto {
  readonly subtle: SubtleCrypto;
  getRandomValues<T extends Uint8Array>(array: T): T;
}

// ── IndexedDB ────────────────────────────────────────────────────────────────

declare type IDBTransactionMode = 'readonly' | 'readwrite';

declare interface IDBValidKey {}

declare interface IDBEvent {
  readonly type: string;
}

declare interface IDBRequest<T = unknown> {
  result: T;
  error: Error | null;
  onsuccess: ((event: IDBEvent) => void) | null;
  onerror: ((event: IDBEvent) => void) | null;
}

declare interface IDBOpenDBRequest extends IDBRequest<IDBDatabase> {
  onupgradeneeded: ((event: IDBEvent) => void) | null;
  onblocked: ((event: IDBEvent) => void) | null;
}

declare interface IDBObjectStore {
  put(value: unknown, key?: string | number): IDBRequest<IDBValidKey>;
  get(key: string | number): IDBRequest<unknown>;
  getKey(key: string | number): IDBRequest<IDBValidKey | undefined>;
  getAll(): IDBRequest<unknown[]>;
  getAllKeys(): IDBRequest<IDBValidKey[]>;
  delete(key: string | number): IDBRequest<undefined>;
  clear(): IDBRequest<undefined>;
}

declare interface IDBTransaction {
  readonly error: Error | null;
  objectStore(name: string): IDBObjectStore;
  oncomplete: ((event: IDBEvent) => void) | null;
  onerror: ((event: IDBEvent) => void) | null;
  onabort: ((event: IDBEvent) => void) | null;
}

declare interface IDBDatabase {
  createObjectStore(name: string): IDBObjectStore;
  objectStoreNames: { contains(name: string): boolean };
  transaction(storeNames: string, mode: IDBTransactionMode): IDBTransaction;
  close(): void;
}

declare interface IDBFactory {
  open(name: string, version?: number): IDBOpenDBRequest;
  deleteDatabase(name: string): IDBOpenDBRequest;
}
