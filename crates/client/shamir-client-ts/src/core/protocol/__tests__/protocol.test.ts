/**
 * Unit tests for runHandshake() — the 4-message SCRAM-Argon2id handshake.
 *
 * No live server. A real `WsFramer` wraps a `FakeSocket`; the injected
 * `FakePlatform` uses deterministic SCRAM primitives, while challenge identity
 * signatures are created with real Ed25519.
 *
 * rmp_serde POSITIONAL ARRAY wire formats (documented in protocol.ts):
 *   Challenge = [salt(16), memory_kb, time, parallelism,
 *                argon2_version(0x13), server_nonce(32)]
 *   AuthOk    = [server_signature, server_pub_key, identity_sig,
 *                session_id(32), expires_at_ns,
 *                resumption_ticket?, resumption_expires_at_ns?,
 *                server_query_version?]
 */

import { describe, it, expect, vi } from 'vitest';
import type { Socket, Platform, Argon2Params } from '../../support/platform.js';
import { WsFramer, encode, decode } from '../framing.js';
import { runHandshake } from '../protocol.js';
import { ChallengeLayoutError, HandshakeVersionMismatchError, ServerIdentityChangedError } from '../../support/errors.js';
import { serverChallenge } from '../../support/__tests__/challenge-fixtures.js';
import * as ed from '@noble/ed25519';
import { sha512 } from '@noble/hashes/sha512';
import { sha256 } from '@noble/hashes/sha256';
import { readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { verifyChallengeIdentity } from '../scram.js';
import {
  buildAuthMessage,
  ARGON2_VERSION_13,
  BINDING_MODE_TLS_NO_EXPORT,
  BINDING_MODE_NONE,
  TRANSPORT_KIND_UNIX,
} from '../scram.js';

if (ed.etc.sha512Sync === undefined) ed.etc.sha512Sync = (...m) => sha512(ed.etc.concatBytes(...m));
const TEST_IDENTITY_SEED = new Uint8Array(32).fill(0x39);
const TEST_IDENTITY_PUB = ed.getPublicKey(TEST_IDENTITY_SEED);

function fixtureHex(hex: string): Uint8Array {
  if (hex.length % 2 !== 0) throw new Error('fixture hex must have even length');
  return Uint8Array.from(hex.match(/.{2}/g)?.map((byte) => Number.parseInt(byte, 16)) ?? []);
}

function toHex(bytes: Uint8Array): string {
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');
}

const vectorDir = resolve(dirname(fileURLToPath(import.meta.url)), '../../../../../../../crates/net/shamir-connect/test-vectors');
const challengeIdentityVector = JSON.parse(readFileSync(resolve(vectorDir, 'challenge_identity_v2.json'), 'utf8')) as {
  inputs: { ed25519_seed_hex: string; client_nonce_hex: string; server_nonce_hex: string; salt_hex: string; memory_kb: number; time: number; parallelism: number; argon2_version: number; transport_kind: number; binding_mode: number; tls_exporter_hex: string };
  expected: { server_pub_key_hex: string; server_pub_key_sha256_hex: string; challenge_identity_input_hex: string; challenge_sig_hex: string };
};
const challengeLayoutVector = JSON.parse(readFileSync(resolve(vectorDir, 'challenge_layout_v2.json'), 'utf8')) as {
  rows: Array<{ name: string; expected: 'accept' | 'reject'; hex: string }>;
};

function challengeIdentityInput(
  clientNonce: Uint8Array,
  fields: { salt: Uint8Array; serverNonce: Uint8Array; memoryKb: number; time: number; parallelism: number; argon2Version: number },
  transportKind: number,
  bindingMode: number,
  pubKeyHash: Uint8Array,
  exporter = new Uint8Array(32),
): Uint8Array {
  const u32 = (n: number) => Uint8Array.of(n >>> 24, n >>> 16, n >>> 8, n);
  const chunks = [new TextEncoder().encode('SHAMIR-CHALLENGE-ID-v1'), pubKeyHash, clientNonce,
    fields.serverNonce, fields.salt, u32(fields.memoryKb), u32(fields.time), u32(fields.parallelism),
    Uint8Array.of(fields.argon2Version, transportKind, bindingMode), exporter];
  const input = new Uint8Array(chunks.reduce((sum, part) => sum + part.length, 0));
  let off = 0;
  for (const part of chunks) { input.set(part, off); off += part.length; }
  return input;
}

class FakeSocket implements Socket {
  sent: Uint8Array[] = [];
  messageHandler: (_data: Uint8Array) => void = () => {};
  closeHandler: (_err?: Error) => void = () => {};
  private _closed = false;

  send(data: Uint8Array): void {
    if (this._closed) throw new Error('connection closed');
    this.sent.push(data);
  }
  onMessage(h: (data: Uint8Array) => void): void {
    this.messageHandler = h;
  }
  onClose(h: (err?: Error) => void): void {
    this.closeHandler = h;
  }
  close(): Promise<void> {
    this._closed = true;
    this.closeHandler();
    return Promise.resolve();
  }

  /** Push a length-prefixed frame as if received from the server. */
  pushFrame(body: Uint8Array): void {
    const buf = new Uint8Array(4 + body.length);
    const len = body.length >>> 0;
    buf[0] = (len >>> 24) & 0xff;
    buf[1] = (len >>> 16) & 0xff;
    buf[2] = (len >>> 8) & 0xff;
    buf[3] = len & 0xff;
    buf.set(body, 4);
    this.messageHandler(buf);
  }

  simulateClose(err?: Error): void {
    this._closed = true;
    this.closeHandler(err);
  }
}

// ─── FakePlatform ───────────────────────────────────────────────────────────
//
// MAKING verifyServerSignature PASS
// ---------------------------------
// verifyServerSignature (scram.ts) computes:
//     expected = platform.hmacSha256(serverKey, authMessage)
// and compares it (timingSafeEqual) to the server_signature in AuthOk.
//
// `serverKey` is produced inside computeClientProof as:
//     saltedPassword = platform.argon2id(password, salt, kdf)
//     serverKey      = platform.hmacSha256(saltedPassword, "Server Key")
//
// Therefore the test must compute `serverKey` EXACTLY the same way the
// protocol does, then set AuthOk.server_signature = hmacSha256(serverKey,
// authMessage). For that to be reproducible, the fake platform's crypto
// primitives must be DETERMINISTIC functions of their inputs (not random).
//
// Approach: a tiny non-cryptographic but deterministic HMAC/SHA/argon2
// stand-in. It does NOT need to be secure — only stable end-to-end so the
// two sides of the comparison agree. `authMessage` is rebuilt with the real
// buildAuthMessage() using the SAME values the test put in the challenge, so
// it is byte-identical to what protocol.ts builds internally.

/**
 * FNV-1a hash folded into a u32 (deterministic, non-crypto).
 */
function fnv1a32(bytes: Uint8Array): number {
  let h = 0x811c9dc5 >>> 0;
  for (let i = 0; i < bytes.length; i++) {
    h = Math.imul(h ^ bytes[i], 0x01000193) >>> 0;
  }
  return h >>> 0;
}

/** Write big-endian u32 into a Uint8Array at offset (no DataView, to avoid
 *  subarray/detached byteOffset pitfalls). */
function wrU32(b: Uint8Array, off: number, v: number): void {
  b[off] = (v >>> 24) & 0xff;
  b[off + 1] = (v >>> 16) & 0xff;
  b[off + 2] = (v >>> 8) & 0xff;
  b[off + 3] = v & 0xff;
}

/**
 * Deterministic "HMAC-SHA256" stand-in: NOT secure, but a stable 32-byte
 * digest of (key || data). Both protocol.ts and the test call this with
 * identical inputs, so outputs agree.
 */
function fakeHmac(key: Uint8Array, data: Uint8Array): Uint8Array {
  // Always copy inputs into a fresh buffer so subarray views / detached
  // buffers can't bite us.
  const cat = new Uint8Array(key.length + data.length);
  cat.set(key, 0);
  cat.set(data, key.length);

  // Seed from two FNV passes with different init constants.
  let s0 = fnv1a32(cat);
  let s1 = fnv1a32(cat);
  // perturb s1 by hashing a slightly different view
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

/** Deterministic 32-byte "salted password" stand-in for argon2id. */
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

function fakeSha256(data: Uint8Array): Uint8Array {
  return new Uint8Array(sha256(data));
}

function makeFakePlatform(): Platform {
  // The fake HMAC/KDF are deterministic; Ed25519 challenge signatures are real.
  const platform: Platform = {
    hmacSha256: (k, d) => fakeHmac(k, d),
    sha256: (d) => fakeSha256(d),
    randomBytes: (n) => {
      // Deterministic but content-varied nonce so it isn't all zeros.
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

// ─── wire-frame builders ────────────────────────────────────────────────────

/** 16-byte salt used in every test. */
const SALT = new Uint8Array(16).fill(0xa5);
/** 32-byte server nonce used in every test. */
const SERVER_NONCE = new Uint8Array(32).fill(0x5a);
/** Valid, in-bounds KDF params. */
const KDF = {
  memoryKb: 65536,
  time: 3,
  parallelism: 1,
  argon2Version: ARGON2_VERSION_13,
};

function signedChallengeFrame(
  clientNonce: Uint8Array,
  fields: { salt: Uint8Array; memoryKb: number; time: number; parallelism: number; argon2Version: number; serverNonce: Uint8Array },
  transportKind: number,
  bindingMode: number,
  exporter: Uint8Array,
  seed: Uint8Array,
): { body: Uint8Array; publicKey: Uint8Array } {
  const publicKey = ed.getPublicKey(seed);
  const signatureInput = challengeIdentityInput(clientNonce, fields, transportKind, bindingMode, fakeSha256(publicKey), exporter);
  return { body: encode(serverChallenge(2, { ...fields, serverPubKey: publicKey, challengeSig: ed.sign(signatureInput, seed) })), publicKey };
}

function challengeFrame(
  overrides: Partial<{ salt: Uint8Array; memoryKb: number; time: number; parallelism: number; argon2Version: number; serverNonce: Uint8Array }> = {},
  transportKind = 0x02,
  bindingMode = BINDING_MODE_TLS_NO_EXPORT,
  exporter = new Uint8Array(32),
  clientNonce = new Uint8Array(32).map((_, i) => (i * 31 + 7) & 0xff),
): Uint8Array {
  const fields = {
    salt: overrides.salt ?? SALT,
    memoryKb: overrides.memoryKb ?? KDF.memoryKb,
    time: overrides.time ?? KDF.time,
    parallelism: overrides.parallelism ?? KDF.parallelism,
    argon2Version: overrides.argon2Version ?? KDF.argon2Version,
    serverNonce: overrides.serverNonce ?? SERVER_NONCE,
  };
  return signedChallengeFrame(clientNonce, fields, transportKind, bindingMode, exporter, TEST_IDENTITY_SEED).body;
}

/**
 * Compute the server_signature the fake platform's verifyServerSignature
 * will accept, by mirroring computeClientProof's key schedule.
 *
 * Mirrors scram.ts::computeClientProof:
 *   saltedPassword = argon2id(password, salt, kdf)
 *   serverKey      = hmacSha256(saltedPassword, "Server Key")
 *   serverSig      = hmacSha256(serverKey, authMessage)
 *
 * `authMessage` is rebuilt with the real buildAuthMessage() using the SAME
 * values the test put in the challenge, so it is byte-identical to what
 * protocol.ts builds internally.
 */
function computeServerSignature(
  platform: Platform,
  username: string,
  password: string,
  clientNonce: Uint8Array,
  salt: Uint8Array,
  kdf: typeof KDF,
  serverNonce: Uint8Array,
  transportKind = 0x02,
  bindingMode = BINDING_MODE_TLS_NO_EXPORT,
  exporter = new Uint8Array(32),
): Uint8Array {
  const authMessage = buildAuthMessage(username.normalize('NFC'), clientNonce, {
    serverNonce, salt, kdf, transportKind, bindingMode,
    tlsExporterOrZeros: exporter, supportedVersion: 2,
  });
  const syncArgon = platform.argon2id as unknown as (pw: Uint8Array, s: Uint8Array, p: Argon2Params) => Uint8Array;
  const salted = syncArgon(new TextEncoder().encode(password), salt, {
    memoryKb: kdf.memoryKb, time: kdf.time, parallelism: kdf.parallelism,
  });
  const serverKey = platform.hmacSha256(salted, new TextEncoder().encode('Server Key'));
  return platform.hmacSha256(serverKey, authMessage);
}


function authOkBody(serverSignature: Uint8Array, serverPubKey: Uint8Array, sessionId: Uint8Array, expiresAtNs: bigint, tail: unknown[] = []): Uint8Array {
  return encode([serverSignature, serverPubKey, new Uint8Array(64), sessionId, expiresAtNs, ...tail]);
}


function readAuthInit(socket: FakeSocket): {
  user: string;
  client_nonce: Uint8Array;
  binding_mode: number;
  version: number;
} {
  // socket.sent[0] is the full length-prefixed frame; payload starts at byte 4.
  const frame = socket.sent[0];
  const payload = frame.subarray(4);
  return decode(payload) as {
    user: string;
    client_nonce: Uint8Array;
    binding_mode: number;
    version: number;
  };
}

// ─── tests ──────────────────────────────────────────────────────────────────

const VECTOR_USERNAME = 'vector-user';
const VECTOR_PASSWORD = 'vector-password';

describe('shared v2 challenge vectors', () => {

  it('consumes the challenge identity fixture with independent transcript and Ed25519 checks', () => {
    const input = challengeIdentityVector.inputs;
    const expected = challengeIdentityVector.expected;
    const seed = fixtureHex(input.ed25519_seed_hex);
    const serverPubKey = ed.getPublicKey(seed);
    const exporter = fixtureHex(input.tls_exporter_hex);
    const clientNonce = fixtureHex(input.client_nonce_hex);
    const serverNonce = fixtureHex(input.server_nonce_hex);
    const salt = fixtureHex(input.salt_hex);
    const pubKeyHash = new Uint8Array(sha256(serverPubKey));
    const u32be = (n: number) => Uint8Array.of(n >>> 24, n >>> 16, n >>> 8, n);
    const chunks = [new TextEncoder().encode('SHAMIR-CHALLENGE-ID-v1'), pubKeyHash, clientNonce, serverNonce, salt,
      u32be(input.memory_kb), u32be(input.time), u32be(input.parallelism),
      Uint8Array.of(input.argon2_version, input.transport_kind, input.binding_mode), exporter];
    const transcript = new Uint8Array(chunks.reduce((total, chunk) => total + chunk.length, 0));
    let offset = 0;
    for (const chunk of chunks) { transcript.set(chunk, offset); offset += chunk.length; }
    const signature = ed.sign(transcript, seed);
    expect(toHex(transcript)).toBe(expected.challenge_identity_input_hex);
    expect(toHex(serverPubKey)).toBe(expected.server_pub_key_hex);
    expect(toHex(pubKeyHash)).toBe(expected.server_pub_key_sha256_hex);
    expect(toHex(signature)).toBe(expected.challenge_sig_hex);
    expect(ed.verify(fixtureHex(expected.challenge_sig_hex), fixtureHex(expected.challenge_identity_input_hex), fixtureHex(expected.server_pub_key_hex), { zip215: false })).toBe(true);

    const platform: Platform = { ...makeFakePlatform(), sha256: (bytes) => new Uint8Array(sha256(bytes)) };
    verifyChallengeIdentity(platform, {
      serverPubKey, challengeSig: fixtureHex(expected.challenge_sig_hex), clientNonce, serverNonce, salt,
      kdf: { memoryKb: input.memory_kb, time: input.time, parallelism: input.parallelism, argon2Version: input.argon2_version },
      transportKind: input.transport_kind, bindingMode: input.binding_mode, tlsExporterOrZeros: exporter,
      trustedPin: fixtureHex(expected.server_pub_key_sha256_hex),
    });
  });

  it.each(challengeLayoutVector.rows)('applies $name rotation-layout vector through a signed outer challenge ($expected)', async (row) => {
    const platform = makeFakePlatform();
    const socket = new FakeSocket();
    const framer = new WsFramer(socket);
    const nonce = platform.randomBytes(32);
    const rotation = fixtureHex(row.hex);
    const fields = { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism,
      argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE };
    const publicKey = ed.getPublicKey(TEST_IDENTITY_SEED);
    const identityInput = challengeIdentityInput(nonce, fields, 0x02, BINDING_MODE_TLS_NO_EXPORT, fakeSha256(publicKey));
    const outer = encode(serverChallenge(2, { ...fields, serverPubKey: publicKey, challengeSig: ed.sign(identityInput, TEST_IDENTITY_SEED), challengeRotation: rotation }));
    socket.pushFrame(outer);
    socket.pushFrame(encode({ error: 'fixture complete' }));
    const argon = vi.fn(platform.argon2id);
    platform.argon2id = argon;
    const attempt = runHandshake(platform, framer, VECTOR_USERNAME, VECTOR_PASSWORD, undefined, undefined, fakeSha256(publicKey));
    if (row.expected === 'accept') {
      await expect(attempt).rejects.toThrow('authentication failed: fixture complete');
      expect(argon).toHaveBeenCalledTimes(1);
      expect(socket.sent).toHaveLength(2);
    } else {
      await expect(attempt).rejects.toBeInstanceOf(ChallengeLayoutError);
      expect(argon).not.toHaveBeenCalled();
      expect(socket.sent).toHaveLength(1);
    }
  });
});

describe('runHandshake (unit, fake WsFramer + fake Platform)', () => {
  const USERNAME = 'alice';
  const PASSWORD = 'correct horse battery staple';

  /**
   * Push both server frames (challenge + auth_ok) up-front BEFORE awaiting
   * runHandshake. The framer queues inbound frames, so this is safe and
   * simpler than microtask-stepping.
   *
   * Returns the FakeSocket so the test can inspect sent frames afterwards.
   */
  function buildHandshake(opts: {
    challengeBody?: Uint8Array;
    authOkBody: Uint8Array;
    transportKind?: number;
    bindingMode?: number;
    exporter?: Uint8Array;
  }): { socket: FakeSocket; framer: WsFramer; platform: Platform; p: Promise<unknown> } {
    const socket = new FakeSocket();
    const framer = new WsFramer(socket);
    const platform = makeFakePlatform();

    socket.pushFrame(opts.challengeBody ?? challengeFrame({}, opts.transportKind ?? 0x02, opts.bindingMode ?? BINDING_MODE_TLS_NO_EXPORT, opts.exporter ?? new Uint8Array(32), platform.randomBytes(32)));
    socket.pushFrame(opts.authOkBody);

    const p = runHandshake(platform, framer, USERNAME, PASSWORD);
    return { socket, framer, platform, p };
  }

  // The test signer uses the same marker-independent transcript fields as v2 auth_init.

  it('rejects a 6-element v1 challenge as a typed layout failure before proof (N3)', async () => {
    const socket = new FakeSocket();
    const framer = new WsFramer(socket);
    const platform = makeFakePlatform();
    const nonce = platform.randomBytes(32);
    const argon2id = vi.fn(platform.argon2id);
    platform.argon2id = argon2id;
    const oldShape = encode(serverChallenge(1, { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism, serverNonce: SERVER_NONCE }));
    socket.pushFrame(oldShape);
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD);
    await expect(attempt).rejects.toBeInstanceOf(ChallengeLayoutError);
    expect(argon2id).not.toHaveBeenCalled();
    expect(readAuthInit(socket).version).toBe(2);
    expect(socket.sent).toHaveLength(1);
  });
  it('requires exactly 9 challenge elements before Argon2id or proof', async () => {
    const socket = new FakeSocket(); const framer = new WsFramer(socket); const platform = makeFakePlatform();
    const argon = vi.fn(platform.argon2id); platform.argon2id = argon;
    const eightFields = serverChallenge(2, {
      salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism,
      serverNonce: SERVER_NONCE, serverPubKey: TEST_IDENTITY_PUB, challengeSig: new Uint8Array(64),
    }).slice(0, 8);
    socket.pushFrame(encode(eightFields));
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD);
    await expect(attempt).rejects.toBeInstanceOf(ChallengeLayoutError);
    expect(argon).not.toHaveBeenCalled();
    expect(readAuthInit(socket).version).toBe(2);
    expect(socket.sent).toHaveLength(1);
  });

  it('rejects a challenge with a field of the wrong MessagePack type as ChallengeLayoutError', async () => {
    const socket = new FakeSocket(); const framer = new WsFramer(socket); const platform = makeFakePlatform();
    const fields = serverChallenge(2, {
      salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism,
      serverNonce: SERVER_NONCE, serverPubKey: TEST_IDENTITY_PUB, challengeSig: new Uint8Array(64),
    });
    fields[0] = 7;
    socket.pushFrame(encode(fields));
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD);
    await expect(attempt).rejects.toBeInstanceOf(ChallengeLayoutError);
    expect(socket.sent).toHaveLength(1);
  });

  it('rejects a malformed challenge array as ChallengeLayoutError before proof', async () => {
    const socket = new FakeSocket(); const framer = new WsFramer(socket); const platform = makeFakePlatform();
    const argon = vi.fn(platform.argon2id); platform.argon2id = argon;
    const invalid = new Uint8Array(9); invalid[0] = 0x81;
    socket.pushFrame(invalid);
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD);
    await expect(attempt).rejects.toBeInstanceOf(ChallengeLayoutError);
    expect(argon).not.toHaveBeenCalled();
    expect(readAuthInit(socket).version).toBe(2);
    expect(socket.sent).toHaveLength(1);
  });

  it('rejects a valid rogue signer against a configured pin before proof (N1)', async () => {
    const platform = makeFakePlatform(); const socket = new FakeSocket(); const framer = new WsFramer(socket);
    const nonce = platform.randomBytes(32);
    socket.pushFrame(challengeFrame({}, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), nonce));
    const wrongPin = new Uint8Array(32).fill(0x77);
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD, undefined, undefined, wrongPin);
    expect(readAuthInit(socket).version).toBe(2);
    await expect(attempt).rejects.toBeInstanceOf(ServerIdentityChangedError);
    expect(socket.sent).toHaveLength(1);
  });
  it('rejects an invalid challenge signature before Argon2id and proof (N2)', async () => {
    const socket = new FakeSocket(); const framer = new WsFramer(socket); const platform = makeFakePlatform();
    const argon = vi.fn(platform.argon2id); platform.argon2id = argon;
    const actualBody = challengeFrame({}, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), platform.randomBytes(32));
    const decoded = decode(actualBody) as unknown[]; (decoded[7] as Uint8Array)[0] ^= 1;
    socket.pushFrame(encode(decoded));
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD);
    await expect(attempt).rejects.toBeInstanceOf(ServerIdentityChangedError);
    expect(argon).not.toHaveBeenCalled();
    expect(readAuthInit(socket).version).toBe(2);
    expect(socket.sent).toHaveLength(1);
  });
  it('reports a clean close before challenge as handshake version mismatch', async () => {
    const socket = new FakeSocket(); const framer = new WsFramer(socket);
    const attempt = runHandshake(makeFakePlatform(), framer, USERNAME, PASSWORD);
    socket.simulateClose();
    await expect(attempt).rejects.toBeInstanceOf(HandshakeVersionMismatchError);
    expect(readAuthInit(socket).version).toBe(2);
    expect(socket.sent).toHaveLength(1);
  });
  it('rejects MessagePack trailing bytes as ChallengeLayoutError', async () => {
    const platform = makeFakePlatform(); const socket = new FakeSocket(); const framer = new WsFramer(socket);
    const nonce = platform.randomBytes(32);
    const body = challengeFrame({}, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), nonce);
    const extra = new Uint8Array(body.length + 1); extra.set(body); extra[body.length] = 0;
    socket.pushFrame(extra);
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD);
    await expect(attempt).rejects.toBeInstanceOf(ChallengeLayoutError);
    expect(readAuthInit(socket).version).toBe(2);
    expect(socket.sent).toHaveLength(1);
  });



  it('happy path: returns HandshakeResult with correct fields', async () => {
    const platform = makeFakePlatform();
    const socket = new FakeSocket();
    const framer = new WsFramer(socket);

    // The protocol generates client_nonce from platform.randomBytes; since
    // our fake is deterministic we can predict it.
    const expectedClientNonce = platform.randomBytes(32);
    // Reset randomBytes state by making a fresh platform for the actual run:
    const runPlatform = makeFakePlatform();

    // Pre-compute the server signature using the SAME client_nonce the
    // protocol will emit (the fake randomBytes is deterministic).
    const serverSig = computeServerSignature(
      runPlatform,
      USERNAME,
      PASSWORD,
      expectedClientNonce,
      SALT,
      KDF,
      SERVER_NONCE,
    );

    const sessionId = new Uint8Array(32).fill(0x01);
    const serverPubKey = TEST_IDENTITY_PUB;
    const expiresAtNs = BigInt('1830000000000000000');
    const challenge = signedChallengeFrame(expectedClientNonce, { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism, argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE }, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), TEST_IDENTITY_SEED);
    socket.pushFrame(challenge.body);
    socket.pushFrame(authOkBody(serverSig, challenge.publicKey, sessionId, expiresAtNs));

    const result = await runHandshake(runPlatform, framer, USERNAME, PASSWORD);

    expect(readAuthInit(socket).version).toBe(2);
    expect(result.serverPubKey).toEqual(challenge.publicKey);
    expect(result.expiresAtNs).toBe(expiresAtNs);
    expect(typeof result.expiresAtNs).toBe('bigint');
    // No index-7 → default 0.
    expect(result.serverQueryVersion).toBe(0);
    // No resumption fields → undefined.
    expect(result.resumptionTicket).toBeUndefined();
    expect(result.resumptionExpiresAtNs).toBeUndefined();
  });

  it('happy path: reads serverQueryVersion from positional index 7 when present', async () => {
    const platform = makeFakePlatform();
    const socket = new FakeSocket();
    const framer = new WsFramer(socket);

    const expectedClientNonce = platform.randomBytes(32);
    const runPlatform = makeFakePlatform();
    const serverSig = computeServerSignature(
      runPlatform,
      USERNAME,
      PASSWORD,
      expectedClientNonce,
      SALT,
      KDF,
      SERVER_NONCE,
    );

    const sessionId = new Uint8Array(32).fill(0x03);
    const expiresAtNs = BigInt('9999999999999999999');
    const challenge = signedChallengeFrame(expectedClientNonce, { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism, argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE }, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), TEST_IDENTITY_SEED);
    socket.pushFrame(challenge.body);
    socket.pushFrame(authOkBody(serverSig, challenge.publicKey, sessionId, expiresAtNs, [undefined, undefined, 2]));

    const result = await runHandshake(runPlatform, framer, USERNAME, PASSWORD);
    expect(readAuthInit(socket).version).toBe(2);
    expect(result.serverQueryVersion).toBe(2);
    expect(result.sessionId).toEqual(sessionId);
  });

  // ─── transportKind/bindingMode parameterization (local-IPC support) ────
  //
  // `connectLocal` calls `runHandshake` with `TRANSPORT_KIND_UNIX` /
  // `BINDING_MODE_NONE` instead of the WS-path defaults. These two tests
  // prove the plumbing actually has an effect end to end: (1) the wire
  // `auth_init.binding_mode` reflects the passed-in value, and (2) the
  // `auth_message` the client builds internally (and therefore the
  // server-signature verification) is genuinely different for the two
  // parameter sets — a wrong default silently ignoring the params would
  // make BOTH of these pass trivially, which is why each asserts something
  // that would fail if the parameters were dropped on the floor.

  it('sends binding_mode=NONE in auth_init when called with UNIX transport params', async () => {
    const platform = makeFakePlatform();
    const socket = new FakeSocket();
    const framer = new WsFramer(socket);

    const expectedClientNonce = platform.randomBytes(32);
    const runPlatform = makeFakePlatform();
    const serverSig = computeServerSignature(
      runPlatform, USERNAME, PASSWORD, expectedClientNonce, SALT, KDF, SERVER_NONCE, TRANSPORT_KIND_UNIX, BINDING_MODE_NONE,
    );

    const sessionId = new Uint8Array(32).fill(0x07);
    const expiresAtNs = BigInt('1111111111111111111');

    const challenge = signedChallengeFrame(expectedClientNonce, { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism, argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE }, TRANSPORT_KIND_UNIX, BINDING_MODE_NONE, new Uint8Array(32), TEST_IDENTITY_SEED);
    socket.pushFrame(challenge.body);
    socket.pushFrame(authOkBody(serverSig, challenge.publicKey, sessionId, expiresAtNs));

    const result = await runHandshake(
      runPlatform, framer, USERNAME, PASSWORD, TRANSPORT_KIND_UNIX, BINDING_MODE_NONE, new Uint8Array(32),
    );
    expect(result.sessionId).toEqual(sessionId);
    const sentInit = readAuthInit(socket);
    expect(sentInit.version).toBe(2);
    expect(sentInit.binding_mode).toBe(BINDING_MODE_NONE);
    expect(sentInit.binding_mode).not.toBe(BINDING_MODE_TLS_NO_EXPORT);
  });

  it('rejects a server_signature computed for the wrong binding profile before proof acceptance', async () => {
    const platform = makeFakePlatform(); const socket = new FakeSocket(); const framer = new WsFramer(socket);
    const expectedClientNonce = platform.randomBytes(32);
    const wrongServerSig = computeServerSignature(
      platform, USERNAME, PASSWORD, expectedClientNonce, SALT, KDF, SERVER_NONCE,
      0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32).fill(0x01),
    );
    const unixBody = signedChallengeFrame(expectedClientNonce, { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism, argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE }, TRANSPORT_KIND_UNIX, BINDING_MODE_NONE, new Uint8Array(32), TEST_IDENTITY_SEED);
    socket.pushFrame(unixBody.body);
    socket.pushFrame(encode([wrongServerSig, unixBody.publicKey, new Uint8Array(64), new Uint8Array(32), 1n]));
    await expect(runHandshake(platform, framer, USERNAME, PASSWORD, TRANSPORT_KIND_UNIX, BINDING_MODE_NONE, new Uint8Array(32)))
      .rejects.toThrow(/server signature verification failed/);
  });

  it('rejects a server_signature computed for a different transcript exporter before proof', async () => {
    const platform = makeFakePlatform(); const socket = new FakeSocket(); const framer = new WsFramer(socket);
    const nonce = platform.randomBytes(32); const exporter = new Uint8Array(32).fill(0x22);
    const binding = { transportKind: 0x01, bindingMode: 0x01, exporter };
    const sig = computeServerSignature(platform, USERNAME, PASSWORD, nonce, SALT, KDF, SERVER_NONCE, 0x01, 0x01, new Uint8Array(32).fill(0x11));
    const challenge = signedChallengeFrame(nonce, { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism, argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE }, 0x01, 0x01, exporter, TEST_IDENTITY_SEED);
    socket.pushFrame(challenge.body); socket.pushFrame(encode([sig, challenge.publicKey, new Uint8Array(64), new Uint8Array(32), 1n]));
    await expect(runHandshake(platform, framer, USERNAME, PASSWORD, binding)).rejects.toThrow(/server signature verification failed/);
    expect(socket.sent).toHaveLength(1);
  });

  it('happy path: surfaces resumption ticket + expires when present', async () => {
    const platform = makeFakePlatform(); const socket = new FakeSocket(); const framer = new WsFramer(socket);
    const nonce = platform.randomBytes(32); const sessionId = new Uint8Array(32).fill(5);
    const expiresAtNs = 1234567890123456789n; const ticket = new Uint8Array([1,2,3]); const ticketExpires = 9999999999999999999n;
    const signature = computeServerSignature(platform, USERNAME, PASSWORD, nonce, SALT, KDF, SERVER_NONCE);
    const challenge = signedChallengeFrame(nonce, { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism, argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE }, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), TEST_IDENTITY_SEED);
    socket.pushFrame(challenge.body);
    socket.pushFrame(authOkBody(signature, challenge.publicKey, sessionId, expiresAtNs, [ticket, ticketExpires]));
    const result = await runHandshake(platform, framer, USERNAME, PASSWORD);
    expect(readAuthInit(socket).version).toBe(2);
    expect(result.resumptionTicket).toEqual(ticket);
    expect(result.resumptionExpiresAtNs).toBe(ticketExpires);
    expect(result.serverPubKey).toEqual(challenge.publicKey);
  });

  it('auth_init (first sent frame) carries NFC user, client_nonce, binding_mode, version', async () => {
    const platform = makeFakePlatform();
    const socket = new FakeSocket();
    const framer = new WsFramer(socket);

    const expectedClientNonce = platform.randomBytes(32);
    const runPlatform = makeFakePlatform();
    const serverSig = computeServerSignature(
      runPlatform,
      USERNAME,
      PASSWORD,
      expectedClientNonce,
      SALT,
      KDF,
      SERVER_NONCE,
    );

    const challenge = signedChallengeFrame(expectedClientNonce, { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism, argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE }, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), TEST_IDENTITY_SEED);
    socket.pushFrame(challenge.body);
    socket.pushFrame(authOkBody(serverSig, challenge.publicKey, new Uint8Array(32), BigInt(1)));

    await runHandshake(runPlatform, framer, USERNAME, PASSWORD);

    const init = readAuthInit(socket);
    expect(init.user).toBe(USERNAME.normalize('NFC'));
    expect(init.client_nonce).toBeInstanceOf(Uint8Array);
    expect(init.client_nonce.length).toBe(32);
    expect(init.binding_mode).toBe(BINDING_MODE_TLS_NO_EXPORT);
    expect(init.version).toBe(2);
  });

  it('asserts the v2 hello version on a completed happy-path handshake', async () => {
    const socket = new FakeSocket(); const framer = new WsFramer(socket); const platform = makeFakePlatform();
    const nonce = platform.randomBytes(32);
    const signature = computeServerSignature(platform, USERNAME, PASSWORD, nonce, SALT, KDF, SERVER_NONCE);
    const challenge = signedChallengeFrame(nonce, { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism, argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE }, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), TEST_IDENTITY_SEED);
    socket.pushFrame(challenge.body); socket.pushFrame(authOkBody(signature, challenge.publicKey, new Uint8Array(32), 1n));
    await runHandshake(platform, framer, USERNAME, PASSWORD);
    expect(readAuthInit(socket).version).toBe(2);
  });



  it('rejects when memory_kb exceeds 262144', async () => {
    const socket = new FakeSocket(); const framer = new WsFramer(socket); const platform = makeFakePlatform();
    const argon = vi.fn(platform.argon2id); platform.argon2id = argon;
    socket.pushFrame(challengeFrame({ memoryKb: 262145 }, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), platform.randomBytes(32)));
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD);
    await expect(attempt).rejects.toThrow('kdf_params_rejected');
    expect(argon).not.toHaveBeenCalled(); expect(readAuthInit(socket).version).toBe(2); expect(socket.sent).toHaveLength(1);
  });

  it('rejects when time exceeds 8', async () => {
    const socket = new FakeSocket(); const framer = new WsFramer(socket); const platform = makeFakePlatform();
    const argon = vi.fn(platform.argon2id); platform.argon2id = argon;
    socket.pushFrame(challengeFrame({ time: 9 }, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), platform.randomBytes(32)));
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD);
    await expect(attempt).rejects.toThrow('kdf_params_rejected'); expect(argon).not.toHaveBeenCalled();
    expect(readAuthInit(socket).version).toBe(2); expect(socket.sent).toHaveLength(1);
  });

  it('rejects when parallelism exceeds 8', async () => {
    const socket = new FakeSocket(); const framer = new WsFramer(socket); const platform = makeFakePlatform();
    const argon = vi.fn(platform.argon2id); platform.argon2id = argon;
    socket.pushFrame(challengeFrame({ parallelism: 9 }, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), platform.randomBytes(32)));
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD);
    await expect(attempt).rejects.toThrow('kdf_params_rejected'); expect(argon).not.toHaveBeenCalled();
    expect(readAuthInit(socket).version).toBe(2); expect(socket.sent).toHaveLength(1);
  });

  it('rejects when argon2_version is not 0x13', async () => {
    const socket = new FakeSocket(); const framer = new WsFramer(socket); const platform = makeFakePlatform();
    const argon = vi.fn(platform.argon2id); platform.argon2id = argon;
    socket.pushFrame(challengeFrame({ argon2Version: 0x10 }, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), platform.randomBytes(32)));
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD);
    await expect(attempt).rejects.toThrow('kdf_params_rejected'); expect(argon).not.toHaveBeenCalled();
    expect(readAuthInit(socket).version).toBe(2); expect(socket.sent).toHaveLength(1);
  });

  it.each([
    { memoryKb: 19455 }, { memoryKb: 262145 }, { time: 1 }, { time: 9 },
    { parallelism: 0 }, { parallelism: 9 }, { argon2Version: 0x10 },
  ])('rejects invalid challenge KDF params %# before Argon2/proof', async (override) => {
    const socket = new FakeSocket(); const framer = new WsFramer(socket); const platform = makeFakePlatform();
    const argon2id = vi.fn(platform.argon2id); platform.argon2id = argon2id;
    const nonce = platform.randomBytes(32);
    const rejected = challengeFrame(override, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), nonce);
    socket.pushFrame(rejected);
    const handshake = runHandshake(platform, framer, USERNAME, PASSWORD);
    await expect(handshake).rejects.toThrow('kdf_params_rejected');
    expect(argon2id).not.toHaveBeenCalled();
    expect(readAuthInit(socket).version).toBe(2);
    expect(socket.sent).toHaveLength(1);
  });

  it('accepts inclusive KDF bounds with valid signed v2 challenges', async () => {
    for (const params of [
      { memoryKb: 19456, time: 2, parallelism: 1, argon2Version: 0x13 },
      { memoryKb: 262144, time: 8, parallelism: 8, argon2Version: 0x13 },
    ]) {
      const socket = new FakeSocket(); const framer = new WsFramer(socket); const platform = makeFakePlatform();
      const nonce = platform.randomBytes(32);
      const argon2id = vi.fn(platform.argon2id); platform.argon2id = argon2id;
      const boundaryFields = { ...params, salt: SALT, serverNonce: SERVER_NONCE };
      const serverSig = computeServerSignature(platform, USERNAME, PASSWORD, nonce, SALT, boundaryFields, SERVER_NONCE, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32));
      const signedBoundary = signedChallengeFrame(nonce, boundaryFields, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), TEST_IDENTITY_SEED);
      socket.pushFrame(signedBoundary.body);
      socket.pushFrame(encode([serverSig, signedBoundary.publicKey, new Uint8Array(64), new Uint8Array(32), 1n]));
      const result = await runHandshake(platform, framer, USERNAME, PASSWORD);
      expect(result.serverPubKey).toEqual(signedBoundary.publicKey);
      expect(readAuthInit(socket).version).toBe(2);
      expect(argon2id).toHaveBeenCalledWith(expect.any(Uint8Array), SALT, { memoryKb: params.memoryKb, time: params.time, parallelism: params.parallelism });
      expect(socket.sent).toHaveLength(2);
    }
  });

  it('rejects when salt length is not 16', async () => {
    const platform = makeFakePlatform(); const socket = new FakeSocket(); const framer = new WsFramer(socket);
    const nonce = platform.randomBytes(32);
    socket.pushFrame(challengeFrame({ salt: new Uint8Array(15) }, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), nonce));
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD);
    await expect(attempt).rejects.toBeInstanceOf(ChallengeLayoutError);
    expect(readAuthInit(socket).version).toBe(2); expect(socket.sent).toHaveLength(1);
  });

  it('rejects when server_nonce length is not 32', async () => {
    const platform = makeFakePlatform(); const socket = new FakeSocket(); const framer = new WsFramer(socket);
    const nonce = platform.randomBytes(32);
    socket.pushFrame(challengeFrame({ serverNonce: new Uint8Array(31) }, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), nonce));
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD);
    await expect(attempt).rejects.toBeInstanceOf(ChallengeLayoutError);
    expect(readAuthInit(socket).version).toBe(2); expect(socket.sent).toHaveLength(1);
  });

  // ─── auth_ok validation error paths ────────────────────────────────────

  it('rejects when verifyServerSignature fails (MITM)', async () => {
    const platform = makeFakePlatform(); const socket = new FakeSocket(); const framer = new WsFramer(socket);
    const nonce = platform.randomBytes(32);
    const signature = computeServerSignature(platform, USERNAME, PASSWORD, nonce, SALT, KDF, SERVER_NONCE);
    const challenge = signedChallengeFrame(nonce, { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism, argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE }, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), TEST_IDENTITY_SEED);
    socket.pushFrame(challenge.body);
    socket.pushFrame(authOkBody(new Uint8Array(32).fill(0xde), challenge.publicKey, new Uint8Array(32), BigInt(1)));
    await expect(runHandshake(platform, framer, USERNAME, PASSWORD)).rejects.toThrow(/server signature verification failed \(MITM\?\)/);
  });

  it('rejects auth_ok key continuity mismatch before accepting handshake', async () => {
    const platform = makeFakePlatform(); const socket = new FakeSocket(); const framer = new WsFramer(socket);
    const nonce = platform.randomBytes(32);
    const signature = computeServerSignature(platform, USERNAME, PASSWORD, nonce, SALT, KDF, SERVER_NONCE);
    const challenge = signedChallengeFrame(nonce, { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism, argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE }, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), TEST_IDENTITY_SEED);
    socket.pushFrame(challenge.body);
    socket.pushFrame(authOkBody(signature, new Uint8Array(32).fill(0x99), new Uint8Array(32), BigInt(1)));
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD);
    await expect(attempt).rejects.toBeInstanceOf(ServerIdentityChangedError);
    expect(socket.sent).toHaveLength(2); // auth_init + proof only; mismatch is terminal, with no retry/recovery frame.
  });
  it('rejects when session_id length is not 32', async () => {
    const platform = makeFakePlatform(); const socket = new FakeSocket(); const framer = new WsFramer(socket);
    const nonce = platform.randomBytes(32);
    const serverSig = computeServerSignature(platform, USERNAME, PASSWORD, nonce, SALT, KDF, SERVER_NONCE);
    const challenge = signedChallengeFrame(nonce, { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism, argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE }, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), TEST_IDENTITY_SEED);
    socket.pushFrame(challenge.body);
    socket.pushFrame(encode([serverSig, challenge.publicKey, new Uint8Array(64), new Uint8Array(16), BigInt(1)]));
    await expect(runHandshake(platform, framer, USERNAME, PASSWORD)).rejects.toThrow(/auth_ok\.session_id must be 32 bytes/);
  });


  it('rejects when msg4 is an error map instead of an array', async () => {
    const { p } = buildHandshake({
      authOkBody: encode({ error: 'bad creds' }),
    });
    await expect(p).rejects.toThrow(/authentication failed: bad creds/);
  });
});
