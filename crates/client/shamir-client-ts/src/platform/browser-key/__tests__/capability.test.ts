/**
 * Node-based capability checks: WebCrypto Ed25519 works, but IndexedDB is
 * absent, so the default feature test must return `indexeddb_unavailable`.
 */
import { describe, expect, it } from 'vitest';
import { defaultCrypto, defaultIndexedDb, detectBrowserKeySupport } from '../capability.js';

describe('detectBrowserKeySupport (Node 24)', () => {
  it('exposes WebCrypto Ed25519 non-extractable keys', async () => {
    const crypto = defaultCrypto({});
    expect(crypto).toBeDefined();
    const subtle = crypto!.subtle;
    const pair = (await subtle.generateKey({ name: 'Ed25519' }, false, ['sign', 'verify'])) as CryptoKeyPair;
    expect(pair.privateKey.extractable).toBe(false);
    expect(pair.publicKey.extractable).toBe(true);
    const raw = new Uint8Array(await subtle.exportKey('raw', pair.publicKey));
    expect(raw).toHaveLength(32);
    const probe = new Uint8Array([9, 8, 7, 6, 5, 4, 3, 2]);
    const sig = new Uint8Array(await subtle.sign('Ed25519', pair.privateKey, probe));
    expect(sig).toHaveLength(64);
    await expect(subtle.verify('Ed25519', pair.publicKey, sig, probe)).resolves.toBe(true);
  });

  it('has no global IndexedDB', () => {
    expect(defaultIndexedDb({})).toBeUndefined();
  });

  it('returns indexeddb_unavailable without throwing', async () => {
    const result = await detectBrowserKeySupport();
    expect(result).toEqual({
      ok: false,
      code: 'indexeddb_unavailable',
      message: 'IndexedDB is unavailable in this browser',
    });
  });

  it('accepts an injected fake indexedDB factory shape via unavailable store errors', async () => {
    // An injected factory whose open always fails must yield a typed
    // round-trip failure, never a throw.
    const fake = {
      open: () => {
        const req = {} as IDBOpenDBRequest;
        queueMicrotask(() => {
          if (req.onerror) req.onerror(new Event('error'));
        });
        return req;
      },
      deleteDatabase: () => {
        const req = {} as IDBOpenDBRequest;
        queueMicrotask(() => {
          if (req.onsuccess) req.onsuccess(new Event('success'));
        });
        return req;
      },
    } as unknown as IDBFactory;
    const result = await detectBrowserKeySupport({ indexedDB: fake });
    expect(result.ok).toBe(false);
    if (!result.ok) expect(result.code).toBe('indexeddb_roundtrip_failed');
  });
});
