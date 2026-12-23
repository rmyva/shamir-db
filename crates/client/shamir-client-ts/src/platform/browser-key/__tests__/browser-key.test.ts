/**
 * Browser-key layer tests against a minimal in-memory fake IndexedDB:
 * extractable-key refusals, typed unsupported-environment failures, the full
 * generate/list/load/sign/delete lifecycle, and IDB failure paths.
 */

import { describe, expect, it } from 'vitest';
import { webcrypto } from 'node:crypto';

import {
  detectBrowserKeySupport,
  defaultCrypto,
  defaultIndexedDb,
} from '../capability.js';
import {
  browserKeyCredentialSigner,
  deleteBrowserKeyCredential,
  generateBrowserKeyCredential,
  listBrowserKeyCredentials,
  loadBrowserKeyCredential,
  WebCryptoEd25519Credential,
} from '../credential.js';
import {
  saveBrowserCredential,
  loadStoredBrowserCredential,
  deleteBrowserCredential,
} from '../store.js';
import { isNonExtractablePrivateKey } from '../types.js';
import type { BrowserKeyEnvironment } from '../types.js';

// ── fake IndexedDB ────────────────────────────────────────────────────────────

type Stored = unknown;
type FailureMode = { failPut?: boolean; failPutExceptProbe?: boolean; failOpen?: boolean };

/** Minimal event-target-ish request object matching the used surface. */
class FakeRequest<T> {
  result: T;
  error: Error | undefined;
  onsuccess: ((ev?: unknown) => void) | null = null;
  onerror: ((ev?: unknown) => void) | null = null;
  constructor(result: T, error?: Error, onDone?: (failed: boolean) => void) {
    this.result = result;
    this.error = error;
    queueMicrotask(() => {
      if (error !== undefined) {
        this.onerror?.({ type: 'error' });
      } else {
        this.onsuccess?.({ type: 'success' });
      }
      onDone?.(error !== undefined);
    });
  }
}

class FakeDb {
  readonly stores = new Map<string, Map<IDBValidKey, Stored>>();
  constructor(readonly factory: FakeIdbFactory) {}
  close(): void {}
  createObjectStore(name: string): { name: string } {
    this.stores.set(name, new Map());
    return { name };
  }
  objectStoreNames = { contains: (name: string) => this.stores.has(name) };
  transaction(name: string, _mode: IDBTransactionMode): FakeTransaction {
    const store = this.stores.get(name);
    if (store === undefined) throw new Error('object store not found');
    return new FakeTransaction(store, this.factory.failure);
  }
}

class FakeTransaction {
  oncomplete: (() => void) | null = null;
  onerror: ((ev?: unknown) => void) | null = null;
  onabort: ((ev?: unknown) => void) | null = null;
  private pending = 0;
  private completeTimer: ReturnType<typeof setTimeout> | undefined;
  private failed = false;
  constructor(
    private readonly store: Map<IDBValidKey, Stored>,
    private readonly failure: FailureMode,
  ) {}

  objectStore(_name: string): FakeObjectStore {
    return new FakeObjectStore(this, this.store, this.failure);
  }

  /** Mimic real IDB: `complete` fires in a later macrotask after the last
   *  successful request; a new request cancels a scheduled completion. */
  requestCreated(): void {
    this.pending++;
    if (this.completeTimer !== undefined) {
      clearTimeout(this.completeTimer);
      this.completeTimer = undefined;
    }
  }

  requestDone(failed: boolean): void {
    if (failed) this.failed = true;
    this.pending--;
    if (this.pending <= 0 && this.completeTimer === undefined) {
      this.completeTimer = setTimeout(() => {
        this.completeTimer = undefined;
        if (this.failed) {
          this.onerror?.({ type: 'error' });
          this.onabort?.({ type: 'abort' });
        } else {
          this.oncomplete?.();
        }
      }, 0);
    }
  }
}

class FakeObjectStore {
  constructor(
    private readonly tx: FakeTransaction,
    private readonly store: Map<IDBValidKey, Stored>,
    private readonly failure: FailureMode,
  ) {}

  put(value: Stored, key: IDBValidKey): IDBRequest<IDBValidKey> {
    const fail =
      this.failure.failPut === true ||
      (this.failure.failPutExceptProbe === true && key !== 'probe');
    this.tx.requestCreated();
    if (!fail) this.store.set(key, value);
    const req = new FakeRequest<IDBValidKey>(
      key,
      fail ? new Error('put failed') : undefined,
      (failed) => this.tx.requestDone(failed),
    );
    return req as unknown as IDBRequest<IDBValidKey>;
  }

  get(key: IDBValidKey): IDBRequest<Stored | undefined> {
    this.tx.requestCreated();
    const req = new FakeRequest<Stored | undefined>(this.store.get(key), undefined, (failed) =>
      this.tx.requestDone(failed),
    );
    return req as unknown as IDBRequest<Stored | undefined>;
  }

  getKey(key: IDBValidKey): IDBRequest<IDBValidKey | undefined> {
    this.tx.requestCreated();
    const req = new FakeRequest<IDBValidKey | undefined>(this.store.has(key) ? key : undefined, undefined, (failed) =>
      this.tx.requestDone(failed),
    );
    return req as unknown as IDBRequest<IDBValidKey | undefined>;
  }

  getAll(): IDBRequest<Stored[]> {
    this.tx.requestCreated();
    const req = new FakeRequest<Stored[]>(Array.from(this.store.values()), undefined, (failed) =>
      this.tx.requestDone(failed),
    );
    return req as unknown as IDBRequest<Stored[]>;
  }

  getAllKeys(): IDBRequest<IDBValidKey[]> {
    this.tx.requestCreated();
    const req = new FakeRequest<IDBValidKey[]>(Array.from(this.store.keys()), undefined, (failed) =>
      this.tx.requestDone(failed),
    );
    return req as unknown as IDBRequest<IDBValidKey[]>;
  }

  delete(key: IDBValidKey): IDBRequest<undefined> {
    this.tx.requestCreated();
    this.store.delete(key);
    const req = new FakeRequest<undefined>(undefined, undefined, (failed) =>
      this.tx.requestDone(failed),
    );
    return req as unknown as IDBRequest<undefined>;
  }

  clear(): IDBRequest<undefined> {
    this.tx.requestCreated();
    this.store.clear();
    const req = new FakeRequest<undefined>(undefined, undefined, (failed) =>
      this.tx.requestDone(failed),
    );
    return req as unknown as IDBRequest<undefined>;
  }
}

class FakeOpenRequest {
  result: FakeDb;
  error: Error | undefined;
  onupgradeneeded: ((ev?: unknown) => void) | null = null;
  onsuccess: ((ev?: unknown) => void) | null = null;
  onerror: ((ev?: unknown) => void) | null = null;
  onblocked: ((ev?: unknown) => void) | null = null;
  constructor(factory: FakeIdbFactory, name: string) {
    const existing = factory.databases.get(name);
    const db = existing ?? new FakeDb(factory);
    this.result = db;
    if (factory.failure.failOpen === true) {
      this.error = new Error('open failed');
      queueMicrotask(() => this.onerror?.({ type: 'error' }));
      return;
    }
    if (existing === undefined) {
      factory.databases.set(name, db);
      queueMicrotask(() => {
        this.onupgradeneeded?.({ type: 'upgradeneeded' });
        this.onsuccess?.({ type: 'success' });
      });
    } else {
      queueMicrotask(() => this.onsuccess?.({ type: 'success' }));
    }
  }
}

/** In-memory IDBFactory with the exact surface store.ts/capability.ts use. */
export class FakeIdbFactory {
  readonly databases = new Map<string, FakeDb>();
  failure: FailureMode = {};
  open(name: string, _version?: number): IDBOpenDBRequest {
    return new FakeOpenRequest(this, name) as unknown as IDBOpenDBRequest;
  }
  deleteDatabase(name: string): IDBOpenDBRequest {
    this.databases.delete(name);
    const req = new FakeRequest<undefined>(undefined);
    return req as unknown as IDBOpenDBRequest;
  }
}

// ── fake WebCrypto (deterministic Ed25519-shaped) ────────────────────────────

/** Wrap a real Crypto so generateKey is observable (delegating spy). */
function spySubtle(crypto: Crypto) {
  const real = crypto.subtle;
  const calls: Array<{ extractable: boolean }> = [];
  const wrapped = {
    generateKey: async (alg: { name: string }, extractable: boolean, usages: string[]) => {
      calls.push({ extractable });
      return (real.generateKey as unknown as (a: unknown, e: boolean, u: string[]) => Promise<CryptoKeyPair>)(alg, extractable, usages);
    },
  };
  const subtle = new Proxy(real, {
    get(target, prop, recv) {
      if (prop === 'generateKey') return wrapped.generateKey;
      const value = Reflect.get(target, prop);
      return typeof value === 'function' ? value.bind(target) : Reflect.get(target, prop, recv);
    },
  }) as SubtleCrypto;
  return { subtle, calls };
}

/**
 * Real Node WebCrypto (Ed25519 non-extractable, deterministic Ed25519
 * signing) plus an in-memory IDB factory; the subtle.generateKey probe is
 * observable through the returned spy.
 */
function fakeEnv(overrides: { failure?: FailureMode } = {}): {
  env: BrowserKeyEnvironment;
  crypto: Crypto;
  idb: FakeIdbFactory;
  generateKeyCalls: Array<{ extractable: boolean }>;
} {
  const { subtle, calls } = spySubtle(webcrypto as unknown as Crypto);
  // Delegate every method to the real Node WebCrypto (spread would drop
  // prototype methods like getRandomValues).
  const crypto: Crypto = {
    getRandomValues: <T extends ArrayBufferView>(array: T): T =>
      (webcrypto as unknown as { getRandomValues: (a: ArrayBufferView) => ArrayBufferView }).getRandomValues(array) as T,
    randomUUID: (): string => (webcrypto as unknown as { randomUUID: () => string }).randomUUID(),
    subtle,
  } as unknown as Crypto;
  const idb = new FakeIdbFactory();
  if (overrides.failure) idb.failure = overrides.failure;
  return {
    crypto,
    idb,
    generateKeyCalls: calls,
    env: {
      crypto,
      indexedDB: idb as unknown as IDBFactory,
    },
  };
}

// ── isNonExtractablePrivateKey ────────────────────────────────────────────────

describe('isNonExtractablePrivateKey', () => {
  it('is true only for private + extractable === false objects', () => {
    expect(isNonExtractablePrivateKey({ type: 'private', extractable: false })).toBe(true);
    expect(isNonExtractablePrivateKey({ type: 'private', extractable: true })).toBe(false);
    expect(isNonExtractablePrivateKey({ type: 'public', extractable: false })).toBe(false);
    expect(isNonExtractablePrivateKey(null)).toBe(false);
    expect(isNonExtractablePrivateKey(undefined)).toBe(false);
    expect(isNonExtractablePrivateKey(42)).toBe(false);
    expect(isNonExtractablePrivateKey('private')).toBe(false);
    expect(isNonExtractablePrivateKey({ type: 'private' })).toBe(false);
  });
});

// ── extractable-key refusals ──────────────────────────────────────────────────

describe('extractable keys are refused everywhere', () => {
  const PUB = new Uint8Array(32).fill(1);

  it('saveBrowserCredential throws on an extractable private key', async () => {
    const { env } = fakeEnv();
    const extractable = {
      type: 'private',
      extractable: true,
      algorithm: { name: 'Ed25519' },
    } as unknown as CryptoKey;
    await expect(
      saveBrowserCredential('id1', { privateKey: extractable, publicKeyRaw: PUB }, {
        crypto: env.crypto,
        indexedDB: env.indexedDB,
      }),
    ).rejects.toThrow(/refusing to persist an extractable key/);
  });

  it('loadStoredBrowserCredential rejects stored records without a non-extractable CryptoKey', async () => {
    const { env } = fakeEnv();
    const options = { crypto: env.crypto, indexedDB: env.indexedDB };
    // Persist a record whose privateKey is not a CryptoKey at all, then load:
    // the guard must reject it (never hand back opaque material).
    const idb = env.indexedDB as unknown as FakeIdbFactory;
    // Ensure the db exists by running a save first.
    const good = {
      type: 'private',
      extractable: false,
      algorithm: { name: 'Ed25519' },
    } as unknown as CryptoKey;
    await saveBrowserCredential('seed', { privateKey: good, publicKeyRaw: PUB }, options);
    const liveDb = idb.databases.get('shamir-auth-keys')!;
    const fakeDb = liveDb as unknown as FakeDb;
    fakeDb.stores.get('keys')!.set('bad', {
      privateKey: { type: 'private', extractable: true },
      algorithm: 'Ed25519',
      publicKeyRaw: PUB,
      createdAtNs: 1n,
    });
    await expect(loadStoredBrowserCredential('bad', options)).rejects.toThrow();
    await expect(loadStoredBrowserCredential('seed', options)).resolves.toBeDefined();
    expect(fakeDb.stores.get('keys')!.has('bad')).toBe(true);
  });

  it('WebCryptoEd25519Credential constructor refuses extractable !== false', () => {
    const extractable = {
      type: 'private',
      extractable: true,
    } as unknown as CryptoKey;
    expect(
      () => new WebCryptoEd25519Credential('id', PUB, extractable, 0n),
    ).toThrow(/refusing to use an extractable key/);
    expect(() => new WebCryptoEd25519Credential('id', PUB, undefined as unknown as CryptoKey, 0n)).toThrow();
  });

  it('no path persists or returns an extractable key as ok', async () => {
    const { env } = fakeEnv();
    const options = { crypto: env.crypto, indexedDB: env.indexedDB };
    const extractable = {
      type: 'private',
      extractable: true,
      algorithm: { name: 'Ed25519' },
    } as unknown as CryptoKey;
    await expect(
      saveBrowserCredential('x', { privateKey: extractable, publicKeyRaw: PUB }, options),
    ).rejects.toThrow();
    // The extractable key was never stored.
    const idb = env.indexedDB as unknown as FakeIdbFactory;
    expect(idb.databases.get('shamir-auth-keys')).toBeUndefined();
    await expect(
      deleteBrowserCredential('x', options),
    ).resolves.toBe(false);
  });
});

// ── unsupported environments → typed failures, no generation ──────────────────

describe('unsupported environments return typed failures', () => {
  it('crypto without subtle → webcrypto_unavailable, nothing generated', async () => {
    const idb = new FakeIdbFactory();
    const badCrypto = { subtle: undefined } as unknown as Crypto;
    const result = await generateBrowserKeyCredential({
      crypto: badCrypto,
      indexedDB: idb as unknown as IDBFactory,
    });
    expect(result.ok).toBe(false);
    if (!result.ok) expect(result.code).toBe('webcrypto_unavailable');
    expect(idb.databases.size).toBe(0);
    await expect(
      detectBrowserKeySupport({ crypto: badCrypto, indexedDB: idb as unknown as IDBFactory }),
    ).resolves.toMatchObject({ ok: false, code: 'webcrypto_unavailable' });
  });

  it('Node WebCrypto without IndexedDB → indexeddb_unavailable, no ok credential', async () => {
    const { subtle, calls } = spySubtle(webcrypto as unknown as Crypto);
    const result = await generateBrowserKeyCredential({
      crypto: { subtle } as unknown as Crypto,
      indexedDB: undefined,
    });
    expect(result).toMatchObject({ ok: false, code: 'indexeddb_unavailable' });
    // Feature test ordering: generation probe ran (extractable false) before
    // the IndexedDB check failed.
    expect(calls.length).toBeGreaterThan(0);
    expect(calls[0]!.extractable).toBe(false);
    if (result.ok === true) throw new Error('must not return an ok credential');
  });

  it('defaultCrypto / defaultIndexedDb resolution', () => {
    const { env, crypto, idb } = fakeEnv();
    expect(defaultCrypto({})).toBeDefined();
    expect(defaultIndexedDb({})).toBeUndefined();
    expect(defaultCrypto(env)).toBe(crypto);
    expect(defaultIndexedDb(env)).toBe(idb as unknown as IDBFactory);
  });
});

// ── full lifecycle against the fake IDB ───────────────────────────────────────

describe('browser key lifecycle with fake IndexedDB', () => {
  it('detectBrowserKeySupport returns ok and probes with extractable=false', async () => {
    const { env, idb, generateKeyCalls } = fakeEnv();
    const result = await detectBrowserKeySupport(env);
    expect(result).toEqual({
      ok: true,
      algorithm: 'Ed25519',
      nonExtractable: true,
      indexedDb: true,
    });
    expect(generateKeyCalls.length).toBeGreaterThan(0);
  });

  it('generate → list → load → sign → signer → delete', async () => {
    const { env, idb, generateKeyCalls } = fakeEnv();
    const opts = { databaseName: 'test-db' };
    const envWithDb: BrowserKeyEnvironment & { databaseName?: string } = {
      ...env,
      ...opts,
    };

    const generated = await generateBrowserKeyCredential({ ...envWithDb, id: 'key-a' });
    expect(generated.ok).toBe(true);
    if (!generated.ok) throw new Error('generation must succeed');
    const { credential, record } = generated;
    expect(record).toMatchObject({ id: 'key-a', algorithm: 'Ed25519' });
    expect(record.publicKey).toBeInstanceOf(Uint8Array);
    expect(record.publicKey).toHaveLength(32);
    expect(typeof record.createdAtNs).toBe('bigint');

    // The private key that reached the store is non-extractable.
    const db = idb.databases.get('test-db')!;
    const storedRecs = (db as unknown as FakeDb).stores.get('keys')!;
    const stored = storedRecs.get('key-a') as { privateKey: CryptoKey };
    expect(stored.privateKey.extractable).toBe(false);
    expect(stored.privateKey.type).toBe('private');

    const listed = await listBrowserKeyCredentials(envWithDb);
    expect(listed).toHaveLength(1);
    expect(listed[0]).toEqual(record);

    const loaded = await loadBrowserKeyCredential('key-a', envWithDb);
    expect(loaded.ok).toBe(true);
    if (!loaded.ok) throw new Error('load must succeed');
    expect(Array.from(loaded.credential.publicKey)).toEqual(Array.from(record.publicKey));

    const msg = new Uint8Array([5, 6, 7, 8]);
    const sig = await credential.sign(msg);
    expect(sig).toBeInstanceOf(Uint8Array);
    expect(sig).toHaveLength(64);

    const signer = browserKeyCredentialSigner(credential);
    expect(Array.from(signer.publicKey)).toEqual(Array.from(record.publicKey));
    const sig2 = await signer.sign(msg);
    expect(Array.from(sig2)).toEqual(Array.from(sig));

    const deleted = await deleteBrowserKeyCredential('key-a', envWithDb);
    expect(deleted).toBe(true);
    expect(await deleteBrowserKeyCredential('key-a', envWithDb)).toBe(false);
    await expect(loadBrowserKeyCredential('key-a', envWithDb)).resolves.toMatchObject({
      ok: false,
      code: 'not_found',
    });
    expect(generateKeyCalls.length).toBeGreaterThan(0);
  });

  it('two keys generated in one named database are both loadable', async () => {
    const { env } = fakeEnv();
    const named = { ...env, databaseName: 'two-keys' };
    expect((await generateBrowserKeyCredential({ ...named, id: 'first' })).ok).toBe(true);
    expect((await generateBrowserKeyCredential({ ...named, id: 'second' })).ok).toBe(true);
    await expect(loadBrowserKeyCredential('first', named)).resolves.toMatchObject({ ok: true });
    await expect(loadBrowserKeyCredential('second', named)).resolves.toMatchObject({ ok: true });
  });

  it('the capability probe leaves an existing named database alone', async () => {
    const { env, idb } = fakeEnv();
    const named = { ...env, databaseName: 'kept' };
    expect((await generateBrowserKeyCredential({ ...named, id: 'stays' })).ok).toBe(true);

    await expect(detectBrowserKeySupport(named)).resolves.toMatchObject({ ok: true });

    // Only the named database remains: the probe removed just its own.
    expect([...idb.databases.keys()]).toEqual(['kept']);
    const store = (idb.databases.get('kept') as unknown as FakeDb).stores.get('keys')!;
    expect([...store.keys()]).toEqual(['stays']);
  });

  it('delete via store returns true only while a record exists', async () => {
    const { env } = fakeEnv();
    const options = { databaseName: 'del-db', crypto: env.crypto, indexedDB: env.indexedDB };
    expect(await deleteBrowserCredential('nope', options)).toBe(false);
    const key = {
      type: 'private',
      extractable: false,
      algorithm: { name: 'Ed25519' },
    } as unknown as CryptoKey;
    await saveBrowserCredential('gone', { privateKey: key, publicKeyRaw: new Uint8Array(32) }, options);
    expect(await deleteBrowserCredential('gone', options)).toBe(true);
    expect(await deleteBrowserCredential('gone', options)).toBe(false);
  });
});

// ── IDB failure paths ─────────────────────────────────────────────────────────

describe('IndexedDB failure paths return typed failures', () => {
  it('put failure during generate → store_failed, no ok credential', async () => {
    const { env, idb } = fakeEnv({ failure: { failPutExceptProbe: true } });
    const result = await generateBrowserKeyCredential({
      crypto: env.crypto,
      indexedDB: idb as unknown as IDBFactory,
      databaseName: 'fail-db',
    });
    expect(result.ok).toBe(false);
    if (result.ok === true) throw new Error('must not return ok');
    expect(result.code).toBe('store_failed');
  });

  it('open failure during detect → indexeddb_roundtrip_failed', async () => {
    const { env, idb } = fakeEnv({ failure: { failOpen: true } });
    const result = await detectBrowserKeySupport({
      crypto: env.crypto,
      indexedDB: idb as unknown as IDBFactory,
    });
    expect(result).toMatchObject({ ok: false, code: 'indexeddb_roundtrip_failed' });
  });

  it('open failure during load → store_failed (typed, no throw)', async () => {
    const { env, idb } = fakeEnv({ failure: { failOpen: true } });
    const result = await loadBrowserKeyCredential('any', {
      crypto: env.crypto,
      indexedDB: idb as unknown as IDBFactory,
    });
    expect(result).toMatchObject({ ok: false, code: 'store_failed' });
  });
});

describe('a delete that cannot be carried out', () => {
  it('rejects instead of answering that there was no record', async () => {
    const { env, idb } = fakeEnv();
    const options = { databaseName: 'broken', crypto: env.crypto, indexedDB: env.indexedDB };
    idb.failure.failOpen = true;
    await expect(deleteBrowserCredential('any', options)).rejects.toThrow('open failed');
  });
});
