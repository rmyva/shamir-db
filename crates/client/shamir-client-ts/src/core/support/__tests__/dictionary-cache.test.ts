import { describe, expect, it } from 'vitest';

import {
  DictionaryCache,
  DictionaryFieldError,
  RepoDictionaryScope,
} from '../dictionary/dictionary-cache.js';
import { parseAuthDictionaries } from '../dictionary/dictionary-snapshot.js';
import { WsFramer, encode } from '../../protocol/framing.js';
import { runHandshake } from '../../protocol/protocol.js';
import {
  ARGON2_VERSION_13,
  BINDING_MODE_TLS_NO_EXPORT,
  buildAuthMessage,
} from '../../protocol/scram.js';
import { serverChallenge } from './challenge-fixtures.js';
import * as ed from '@noble/ed25519';
import { sha512 } from '@noble/hashes/sha512';
import { sha256 } from '@noble/hashes/sha256';

import type { Socket, Platform, Argon2Params } from '../platform.js';
import type { DictionarySnapshot } from '../dictionary/dictionary-cache.js';

function snapshot(overrides: Partial<DictionarySnapshot> = {}): DictionarySnapshot {
  return {
    database: 'db',
    repo: 'main',
    incarnation: new Uint8Array(16).fill(7),
    watermark: 2n,
    complete: true,
    entries: [
      [1n, 'age'],
      [2n, 'name'],
    ],
    ...overrides,
  };
}

describe('parseAuthDictionaries', () => {
  it('keeps the closed legacy snapshot wire and rejects unknown members', () => {
    const old = { 0: 'db', 1: 'main', 2: new Uint8Array(16).fill(1), 3: 2, 4: true, 5: [] };
    expect(parseAuthDictionaries([old])[0]).toEqual(snapshot({ incarnation: new Uint8Array(16).fill(1), entries: [] }));
    expect(() => parseAuthDictionaries([{ ...old, 6: new Uint8Array(16), 7: 1 }])).toThrow(/unknown member/);
  });

  it('absent_tail_parses_to_empty', () => {
    expect(parseAuthDictionaries(undefined)).toEqual([]);
    expect(parseAuthDictionaries(null)).toEqual([]);
    expect(parseAuthDictionaries([])).toEqual([]);
  });

  it('a_well_formed_snapshot_parses', () => {
    const parsed = parseAuthDictionaries([
      {
        0: 'db',
        1: 'main',
        2: new Uint8Array(16).fill(1),
        3: 2,
        4: true,
        5: [
          [1, 'age'],
          [2, 'name'],
        ],
      },
    ]);
    expect(parsed).toHaveLength(1);
    expect(parsed[0]).toEqual(snapshot({ incarnation: new Uint8Array(16).fill(1) }));
  });

  it('incomplete_with_entries_refuses', () => {
    expect(() =>
      parseAuthDictionaries([{ 0: 'db', 1: 'main', 2: new Uint8Array(16), 3: 0, 4: false, 5: [[1, 'age']] }]),
    ).toThrow(/complete/);
  });

  it('a_short_inc_refuses', () => {
    expect(() =>
      parseAuthDictionaries([{ 0: 'db', 1: 'main', 2: new Uint8Array(4), 3: 0, 4: true, 5: [] }]),
    ).toThrow(/16-byte/);
  });

  it('unknown_members_and_bad_ids_refuse', () => {
    expect(() => parseAuthDictionaries([{ 9: 1 }])).toThrow(/unknown member/);
    expect(() =>
      parseAuthDictionaries([{ 0: 'db', 1: 'r', 2: new Uint8Array(16), 3: 0, 4: true, 5: [[0, 'x']] }]),
    ).toThrow(/nonzero/);
    expect(() =>
      parseAuthDictionaries([{ 0: 'db', 1: 'r', 2: new Uint8Array(16), 3: 0, 4: true, 5: [[3, 'a'], [2, 'b']] }]),
    ).toThrow(/ascending/);
    expect(() =>
      // Ascending ids with a REPEATED NAME: isolates the bijection check
      // (the duplicate-id input above already trips the ascending check
      // first, matching the Rust SnapshotVisitor's check order).
      parseAuthDictionaries([{ 0: 'db', 1: 'r', 2: new Uint8Array(16), 3: 0, 4: true, 5: [[1, 'a'], [2, 'a']] }]),
    ).toThrow(/bijection/);
  });
});

describe('DictionaryCache', () => {
  it('a_delivered_snapshot_populates_and_resolves', () => {
    const cache = new DictionaryCache();
    cache.applySnapshots([snapshot()]);
    expect(cache.incarnationOf('db', 'main')).toEqual(new Uint8Array(16).fill(7));
    expect(cache.watermarkOf('db', 'main')).toBe(2n);
    expect(cache.isComplete('db', 'main')).toBe(true);
    expect(cache.fieldMap('db', 'main')?.getId('age')).toBe(1n);
    expect(cache.fieldMap('db', 'main')?.getId('name')).toBe(2n);
  });

  it('an_incomplete_snapshot_stays_unpopulated', () => {
    const cache = new DictionaryCache();
    cache.applySnapshots([snapshot({ complete: false, entries: [], watermark: 5n })]);
    expect(cache.isComplete('db', 'main')).toBe(false);
    expect(cache.watermarkOf('db', 'main')).toBe(5n);
    expect(cache.fieldMap('db', 'main')?.size()).toBe(0);
  });

  it('a_fresh_authorization_replaces_the_cache_wholesale', () => {
    const cache = new DictionaryCache();
    cache.applySnapshots([snapshot()]);
    // New authorization: different Inc, different spelling set — no merge.
    cache.applySnapshots([
      snapshot({
        incarnation: new Uint8Array(16).fill(9),
        watermark: 3n,
        entries: [[4n, 'city']],
      }),
    ]);
    expect(cache.incarnationOf('db', 'main')).toEqual(new Uint8Array(16).fill(9));
    expect(cache.fieldMap('db', 'main')?.getId('age')).toBeUndefined();
    expect(cache.fieldMap('db', 'main')?.getId('city')).toBe(4n);
  });

  it('an_undelivered_repo_reads_undefined', () => {
    const cache = new DictionaryCache();
    cache.applySnapshots([snapshot()]);
    expect(cache.incarnationOf('db', 'other')).toBeUndefined();
    expect(cache.fieldMap('db', 'other')).toBeUndefined();
  });
});

describe('RepoDictionaryScope', () => {
  it('lowers_through_the_delivered_map_and_projects_the_exact_inc', () => {
    const cache = new DictionaryCache();
    cache.applySnapshots([snapshot()]);
    const scope = new RepoDictionaryScope(cache, 'db', 'main');
    expect(scope.repo()).toBe('main');
    expect(scope.incarnation()).toEqual(new Uint8Array(16).fill(7));
    expect(scope.field('age')).toBe(1n);
    expect(scope.missing(['age', 'email', 'email'])).toEqual(['email']);
  });

  it('gives every name nobody has written an id of its own', () => {
    // One id for both would be one grouping key twice, which the server refuses.
    const scope = new RepoDictionaryScope(new DictionaryCache(), 'db', 'main', undefined, new Set(['x', 'y']));
    expect([scope.field('x'), scope.field('y'), scope.field('z')])
      .toEqual([0xffff_ffff_ffff_ffffn, 0xffff_ffff_ffff_fffen, undefined]);
  });

  it('an_undelivered_repo_refuses_an_inc_never_a_placeholder', () => {
    const cache = new DictionaryCache();
    const scope = new RepoDictionaryScope(cache, 'db', 'ghost');
    expect(() => scope.incarnation()).toThrow(/op 60/);
    expect(() => scope.touch(['x'])).toThrow(DictionaryFieldError);
  });

  it('touch_applies_sparsely_and_never_raises_the_delivered_watermark', () => {
    const cache = new DictionaryCache();
    cache.applySnapshots([snapshot()]);
    const scope = new RepoDictionaryScope(cache, 'db', 'main', (names) => {
      const reply = new Map<string, bigint>();
      names.forEach((name, index) => reply.set(name, 100n + BigInt(index)));
      return reply;
    });
    expect(scope.missing(['email'])).toEqual(['email']);
    scope.touch(['email']);
    expect(scope.field('email')).toBe(100n);
    // Sparse: the delivered watermark is untouched by the touch reply.
    expect(scope.watermark()).toBe(2n);
  });
});

describe('DictionaryFieldError', () => {
  it('names_the_spelling_and_types_the_failure', () => {
    const error = new DictionaryFieldError('speling');
    expect(error.field).toBe('speling');
    expect(error.code).toBe('unknown_field');
    expect(error.message).toContain('speling');
  });
});

// ── auth_ok dictionaries-tail selection (runHandshake end-to-end) ───────────
//
// Moved here from protocol/__tests__/protocol.test.ts: that folder is at its
// 7-entry layout budget, so the exact-length index-selection tests live with
// the dictionary cache they feed. Assertions are unchanged — only the
// (self-contained) harness is local to this file.

if (ed.etc.sha512Sync === undefined) ed.etc.sha512Sync = (...m) => sha512(ed.etc.concatBytes(...m));

const AUTH_OK_USERNAME = 'alice';
const AUTH_OK_PASSWORD = 'correct horse battery staple';
const TAIL_IDENTITY_SEED = new Uint8Array(32).fill(0x39);
const TAIL_SALT = new Uint8Array(16).fill(0xa5);
const TAIL_SERVER_NONCE = new Uint8Array(32).fill(0x5a);
const TAIL_KDF = {
  memoryKb: 65536,
  time: 3,
  parallelism: 1,
  argon2Version: ARGON2_VERSION_13,
};

/** Minimal length-prefixed frame socket: enough for the WsFramer handshake. */
class TailSocket implements Socket {
  private handler: (_data: Uint8Array) => void = () => {};
  private closer: (_err?: Error) => void = () => {};
  private closed = false;

  send(data: Uint8Array): void {
    if (this.closed) throw new Error('connection closed');
    void data;
  }
  onMessage(h: (data: Uint8Array) => void): void {
    this.handler = h;
  }
  onClose(h: (err?: Error) => void): void {
    this.closer = h;
  }
  close(): Promise<void> {
    this.closed = true;
    this.closer();
    return Promise.resolve();
  }
  pushFrame(body: Uint8Array): void {
    const buf = new Uint8Array(4 + body.length);
    const len = body.length >>> 0;
    buf[0] = (len >>> 24) & 0xff;
    buf[1] = (len >>> 16) & 0xff;
    buf[2] = (len >>> 8) & 0xff;
    buf[3] = len & 0xff;
    buf.set(body, 4);
    this.handler(buf);
  }
}

function fnv1a32(bytes: Uint8Array): number {
  let h = 0x811c9dc5 >>> 0;
  for (let i = 0; i < bytes.length; i++) {
    h = Math.imul(h ^ bytes[i], 0x01000193) >>> 0;
  }
  return h >>> 0;
}

function wrU32(b: Uint8Array, off: number, v: number): void {
  b[off] = (v >>> 24) & 0xff;
  b[off + 1] = (v >>> 16) & 0xff;
  b[off + 2] = (v >>> 8) & 0xff;
  b[off + 3] = v & 0xff;
}

function fakeHmac(key: Uint8Array, data: Uint8Array): Uint8Array {
  const cat = new Uint8Array(key.length + data.length);
  cat.set(key, 0);
  cat.set(data, key.length);
  let s0 = fnv1a32(cat);
  let s1 = fnv1a32(cat);
  const tag = new Uint8Array(1);
  tag[0] = 0x5a;
  const cat2 = new Uint8Array(cat.length + 1);
  cat2.set(cat, 0);
  cat2.set(tag, cat.length);
  s1 = fnv1a32(cat2);
  const out = new Uint8Array(32);
  for (let i = 0; i < 8; i++) {
    s0 = (Math.imul(s0, 0x01000193) ^ (i + 0x70)) >>> 0;
    s1 = (Math.imul(s1, 0x01000193) ^ (i + 0xe0)) >>> 0;
    wrU32(out, i * 4, (s0 ^ s1) >>> 0);
  }
  return out;
}

function fakeArgon2(password: Uint8Array, salt: Uint8Array, p: Argon2Params): Uint8Array {
  const tag = new Uint8Array(3);
  tag[0] = p.memoryKb & 0xff;
  tag[1] = p.time & 0xff;
  tag[2] = p.parallelism & 0xff;
  const cat = new Uint8Array(password.length + salt.length + tag.length);
  cat.set(password, 0);
  cat.set(salt, password.length);
  cat.set(tag, password.length + salt.length);
  return fakeHmac(new TextEncoder().encode('argon2'), cat);
}

function tailPlatform(): Platform {
  const platform: Platform = {
    hmacSha256: (k, d) => fakeHmac(k, d),
    sha256: (d) => new Uint8Array(sha256(d)),
    randomBytes: (n) => {
      const out = new Uint8Array(n);
      for (let i = 0; i < n; i++) out[i] = (i * 31 + 7) & 0xff;
      return out;
    },
    timingSafeEqual: (a, b) => {
      if (a.length !== b.length) return false;
      let diff = 0;
      for (let i = 0; i < a.length; i++) diff |= a[i] ^ b[i];
      return diff === 0;
    },
    argon2id: ((pw: Uint8Array, salt: Uint8Array, p: Argon2Params) =>
      fakeArgon2(pw, salt, p)) as unknown as Platform['argon2id'],
    openSocket: async () => {
      throw new Error('not used');
    },
  };
  return platform;
}

function tailChallengeIdentityInput(
  clientNonce: Uint8Array,
  fields: { salt: Uint8Array; serverNonce: Uint8Array; memoryKb: number; time: number; parallelism: number; argon2Version: number },
  pubKeyHash: Uint8Array,
): Uint8Array {
  const u32 = (n: number) => Uint8Array.of(n >>> 24, n >>> 16, n >>> 8, n);
  const chunks: Uint8Array[] = [new TextEncoder().encode('SHAMIR-CHALLENGE-ID-v1'), pubKeyHash, clientNonce,
    fields.serverNonce, fields.salt, u32(fields.memoryKb), u32(fields.time), u32(fields.parallelism),
    Uint8Array.of(fields.argon2Version, 0x02, BINDING_MODE_TLS_NO_EXPORT), new Uint8Array(32)];
  const input = new Uint8Array(chunks.reduce((sum, part) => sum + part.length, 0));
  let off = 0;
  for (const part of chunks) { input.set(part, off); off += part.length; }
  return input;
}

function tailSignedChallenge(clientNonce: Uint8Array): { body: Uint8Array; publicKey: Uint8Array } {
  const publicKey = ed.getPublicKey(TAIL_IDENTITY_SEED);
  const signatureInput = tailChallengeIdentityInput(clientNonce, {
    salt: TAIL_SALT, serverNonce: TAIL_SERVER_NONCE, memoryKb: TAIL_KDF.memoryKb,
    time: TAIL_KDF.time, parallelism: TAIL_KDF.parallelism, argon2Version: TAIL_KDF.argon2Version,
  }, new Uint8Array(sha256(publicKey)));
  const signature = ed.sign(Uint8Array.from(signatureInput), Uint8Array.from(TAIL_IDENTITY_SEED));
  return {
    body: encode(serverChallenge(2, {
      salt: TAIL_SALT, memoryKb: TAIL_KDF.memoryKb, time: TAIL_KDF.time,
      parallelism: TAIL_KDF.parallelism, argon2Version: TAIL_KDF.argon2Version,
      serverNonce: TAIL_SERVER_NONCE, serverPubKey: publicKey, challengeSig: signature,
      challengeRotation: new Uint8Array(0),
    })),
    publicKey,
  };
}

function tailAuthOk(serverSig: Uint8Array, serverPubKey: Uint8Array, sessionId: Uint8Array, expiresAtNs: bigint, tail: unknown[]): Uint8Array {
  return encode([serverSig, serverPubKey, new Uint8Array(64), sessionId, expiresAtNs, ...tail]);
}

describe('runHandshake dictionaries-tail selection (exact length rule)', () => {
  async function tailServerSignature(platform: Platform, clientNonce: Uint8Array): Promise<Uint8Array> {
    const authMessage = buildAuthMessage(AUTH_OK_USERNAME.normalize('NFC'), clientNonce, {
      serverNonce: TAIL_SERVER_NONCE, salt: TAIL_SALT, kdf: TAIL_KDF,
      transportKind: 0x02, bindingMode: BINDING_MODE_TLS_NO_EXPORT,
      tlsExporterOrZeros: new Uint8Array(32), supportedVersion: 2,
    });
    const salted = await platform.argon2id(new TextEncoder().encode(AUTH_OK_PASSWORD), TAIL_SALT, {
      memoryKb: TAIL_KDF.memoryKb, time: TAIL_KDF.time, parallelism: TAIL_KDF.parallelism,
    } as Argon2Params);
    const serverKey = platform.hmacSha256(salted, new TextEncoder().encode('Server Key'));
    return platform.hmacSha256(serverKey, authMessage);
  }

  async function runWithAuthOk(tail: unknown[]): Promise<Awaited<ReturnType<typeof runHandshake>>> {
    const clientPlatform = tailPlatform();
    const socket = new TailSocket();
    const framer = new WsFramer(socket);
    const clientNonce = clientPlatform.randomBytes(32);
    const serverPlatform = tailPlatform();
    const serverSig = await tailServerSignature(serverPlatform, clientNonce);
    const challenge = tailSignedChallenge(clientNonce);
    socket.pushFrame(challenge.body);
    socket.pushFrame(tailAuthOk(serverSig, challenge.publicKey, new Uint8Array(32).fill(0x01), 123n, tail));
    return runHandshake(clientPlatform, framer, AUTH_OK_USERNAME, AUTH_OK_PASSWORD);
  }

  it('a length-10 hinted auth_ok (old server, rotation payload at index 8) yields NO dictionaries', async () => {
    const result = await runWithAuthOk([
      undefined, undefined, 2, { previous_pub_key: new Uint8Array(32), transition_until_ns: 1n }, true,
    ]);
    expect(result.serverQueryVersion).toBe(2);
    expect(result.dictionaries).toEqual([]);
  });

  it('a length-11 hinted auth_ok reads dictionaries from index 10 only', async () => {
    const result = await runWithAuthOk([
      undefined, undefined, 2, { decoy: 'not-dictionaries' }, 'not-a-snapshot', [
        { 0: 'db', 1: 'main', 2: new Uint8Array(16).fill(2), 3: 1, 4: true, 5: [[5, 'age']] },
      ],
    ]);
    expect(result.dictionaries).toHaveLength(1);
    expect(result.dictionaries[0]?.repo).toBe('main');
    expect(result.dictionaries[0]?.entries).toEqual([[5n, 'age']]);
    expect(result.dictionaries[0]?.incarnation).toEqual(new Uint8Array(16).fill(2));
  });
});
