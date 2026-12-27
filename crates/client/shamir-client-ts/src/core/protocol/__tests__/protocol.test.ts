/**
 * Unit tests for runHandshake() — the 4-message SCRAM-Argon2id handshake.
 *
 * No live server. A real `WsFramer` wraps a `FakeSocket`; challenge identity
 * signatures are created with real Ed25519.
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
import type { ChannelBinding } from '../session/binding.js';
import {
  buildAuthMessage,
  ARGON2_VERSION_13,
  BINDING_MODE_TLS_NO_EXPORT,
  BINDING_MODE_TLS_EXPORTER,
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

function signEd25519(message: Uint8Array, seed: Uint8Array): Uint8Array {
  const messageCopy: Uint8Array<ArrayBuffer> = Uint8Array.from(message);
  const seedCopy: Uint8Array<ArrayBuffer> = Uint8Array.from(seed);
  return ed.sign(messageCopy, seedCopy);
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
  exporter: Uint8Array = new Uint8Array(32),
): Uint8Array {
  const u32 = (n: number) => Uint8Array.of(n >>> 24, n >>> 16, n >>> 8, n);
  const chunks: Uint8Array[] = [new TextEncoder().encode('SHAMIR-CHALLENGE-ID-v1'), pubKeyHash, clientNonce,
    fields.serverNonce, fields.salt, u32(fields.memoryKb), u32(fields.time), u32(fields.parallelism),
    Uint8Array.of(fields.argon2Version, transportKind, bindingMode), exporter];
  const input = new Uint8Array(chunks.reduce((sum, part) => sum + part.length, 0));
  let off = 0;
  for (const part of chunks) { input.set(part, off); off += part.length; }
  return input;
}

class FakeSocket implements Socket {
  sent: Uint8Array[] = [];
  /** Sole peer-received byte sink; tests inspect parsed frames, not send-call counts. */
  peerReceived = new Uint8Array(0);
  challengeDelivered = false;
  onAuthInit: ((init: unknown) => void) | undefined;
  private authInitDelivered = false;
  messageHandler: (_data: Uint8Array) => void = () => {};
  closeHandler: (_err?: Error) => void = () => {};
  private _closed = false;

  send(data: Uint8Array): void {
    if (this._closed) throw new Error('connection closed');
    this.sent.push(data);
    // Deliberately deliver partial writes to the peer sink; the stream framing
    // parser below reassembles them before classifying client messages.
    for (let offset = 0; offset < data.length;) {
      const count = Math.min(3, data.length - offset);
      const next = new Uint8Array(this.peerReceived.length + count);
      next.set(this.peerReceived);
      next.set(data.subarray(offset, offset + count), this.peerReceived.length);
      this.peerReceived = next;
      offset += count;
      const authInitHandler = this.onAuthInit;
      if (!this.authInitDelivered && authInitHandler !== undefined && this.peerReceived.length >= 4) {
        const length = new DataView(this.peerReceived.buffer, this.peerReceived.byteOffset, 4).getUint32(0);
        if (this.peerReceived.length >= 4 + length) {
          const init = decode(this.peerReceived.slice(4, 4 + length));
          // auth_init is the positional 4-element array [user, nonce, binding_mode, version].
          if (Array.isArray(init) && init.length === 4 && typeof init[0] === 'string' && Number.isInteger(init[3])) {
            this.authInitDelivered = true;
            authInitHandler(init);
          }
        }
      }
    }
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

  pushRaw(bytes: Uint8Array): void {
    this.messageHandler(bytes);
  }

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

  sendChallenge(body: Uint8Array): void {
    this.challengeDelivered = true;
    this.pushFrame(body);
  }

  simulateClose(err?: Error): void {
    this._closed = true;
    this.closeHandler(err);
  }
}

/** Parse the peer's sole received-byte sink as length-prefixed client frames. */
function peerFrames(socket: FakeSocket): Uint8Array[] {
  const frames: Uint8Array[] = [];
  let offset = 0;
  while (offset < socket.peerReceived.length) {
    if (socket.peerReceived.length - offset < 4) throw new Error('partial frame header at peer');
    const length = new DataView(socket.peerReceived.buffer, socket.peerReceived.byteOffset + offset, 4).getUint32(0);
    offset += 4;
    if (socket.peerReceived.length - offset < length) throw new Error('partial frame body at peer');
    frames.push(socket.peerReceived.slice(offset, offset + length));
    offset += length;
  }
  return frames;
}

function expectOnlyAuthInitAfterChallenge(socket: FakeSocket): void {
  expect(socket.challengeDelivered).toBe(true);
  const frames = peerFrames(socket);
  expect(frames).toHaveLength(1);
  expect(decode(frames[0]!)).toEqual([expect.any(String), expect.any(Uint8Array), expect.any(Number), 2]);
  expect(frames.some((body) => {
    const value = decode(body);
    return value !== null && typeof value === 'object' && 'client_proof' in value;
  })).toBe(false);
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
  const signatureInput = challengeIdentityInput(clientNonce, fields, transportKind, bindingMode, fakeSha256(publicKey), new Uint8Array(exporter));
  return { body: encode(serverChallenge(2, { ...fields, serverPubKey: publicKey, challengeSig: signEd25519(signatureInput, seed), challengeRotation: new Uint8Array(0) })), publicKey };
}

function challengeFrame(
  overrides: Partial<{ salt: Uint8Array; memoryKb: number; time: number; parallelism: number; argon2Version: number; serverNonce: Uint8Array }> = {},
  transportKind = 0x02,
  bindingMode = BINDING_MODE_TLS_NO_EXPORT,
  exporter: Uint8Array = new Uint8Array(32),
  clientNonce: Uint8Array = new Uint8Array(32).map((_, i) => (i * 31 + 7) & 0xff),
): Uint8Array {
  const serverNonce: Uint8Array = new Uint8Array(SERVER_NONCE);
  const fields: { salt: Uint8Array; memoryKb: number; time: number; parallelism: number; argon2Version: number; serverNonce: Uint8Array } = {
    salt: overrides.salt ?? SALT,
    memoryKb: overrides.memoryKb ?? KDF.memoryKb,
    time: overrides.time ?? KDF.time,
    parallelism: overrides.parallelism ?? KDF.parallelism,
    argon2Version: overrides.argon2Version ?? KDF.argon2Version,
    serverNonce: overrides.serverNonce ?? serverNonce,
  };
  return signedChallengeFrame(new Uint8Array(clientNonce), fields, transportKind, bindingMode, new Uint8Array(exporter), TEST_IDENTITY_SEED).body;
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
  exporter: Uint8Array = new Uint8Array(32),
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
  // auth_init is a POSITIONAL 4-element array: [user, client_nonce, binding_mode, version].
  const frame = socket.sent[0];
  const payload = frame.subarray(4);
  const arr = decode(payload) as unknown[];
  return {
    user: arr[0] as string,
    client_nonce: arr[1] as Uint8Array,
    binding_mode: arr[2] as number,
    version: arr[3] as number,
  };
}

/**
 * auth_init is a POSITIONAL 4-element MessagePack array (never a named map):
 * `[user, client_nonce, binding_mode, version]`.
 */
function expectAuthInitV2(init: unknown): void {
  expect(Array.isArray(init)).toBe(true);
  const arr = init as unknown[];
  expect(arr.length).toBe(4);
  expect(typeof arr[0]).toBe('string');
  expect(arr[1]).toBeInstanceOf(Uint8Array);
  expect((arr[1] as Uint8Array).length).toBe(32);
  expect(Number.isInteger(arr[2])).toBe(true);
  expect(arr[3]).toBe(2);
}

// ─── tests ──────────────────────────────────────────────────────────────────

describe('runHandshake (unit, fake WsFramer + fake Platform)', () => {
  const USERNAME = 'alice';
  const PASSWORD = 'correct horse battery staple';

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

    socket.pushFrame(opts.challengeBody ?? challengeFrame({}, opts.transportKind ?? 0x02, opts.bindingMode ?? BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(opts.exporter ?? new Uint8Array(32)), platform.randomBytes(32)));
    socket.pushFrame(opts.authOkBody);

    const p = runHandshake(platform, framer, USERNAME, PASSWORD);
    return { socket, framer, platform, p };
  }

  it('rejects a 6-element v1 challenge as a typed layout failure before proof (N3)', async () => {
    const socket = new FakeSocket();
    const framer = new WsFramer(socket);
    const platform = makeFakePlatform();
    const nonce: Uint8Array = platform.randomBytes(32);
    const argon2id = vi.fn(platform.argon2id);
    platform.argon2id = argon2id;
    const oldShape = encode(serverChallenge(1, { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism, serverNonce: SERVER_NONCE }));
    socket.onAuthInit = (init) => {
      expectAuthInitV2(init);
      socket.sendChallenge(oldShape);
    };
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD);
    await expect(attempt).rejects.toBeInstanceOf(ChallengeLayoutError);
    expect(argon2id).not.toHaveBeenCalled();
    expect(readAuthInit(socket).version).toBe(2);
    expectOnlyAuthInitAfterChallenge(socket);
  });
  it('requires exactly 9 challenge elements before Argon2id or proof', async () => {
    const socket = new FakeSocket(); const framer = new WsFramer(socket); const platform = makeFakePlatform();
    const argon = vi.fn(platform.argon2id); platform.argon2id = argon;
    const eightFields = serverChallenge(2, {
      salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism,
      serverNonce: SERVER_NONCE, serverPubKey: TEST_IDENTITY_PUB, challengeSig: new Uint8Array(64), challengeRotation: new Uint8Array(0),
    }).slice(0, 8);
    socket.onAuthInit = (init) => {
      expectAuthInitV2(init);
      socket.sendChallenge(encode(eightFields));
    };
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD);
    await expect(attempt).rejects.toBeInstanceOf(ChallengeLayoutError);
    expect(argon).not.toHaveBeenCalled();
    expect(readAuthInit(socket).version).toBe(2);
    expectOnlyAuthInitAfterChallenge(socket);
  });
  it('rejects a challenge with a field of the wrong MessagePack type as ChallengeLayoutError', async () => {
    const socket = new FakeSocket(); const framer = new WsFramer(socket); const platform = makeFakePlatform();
    const fields = serverChallenge(2, {
      salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism,
      serverNonce: SERVER_NONCE, serverPubKey: TEST_IDENTITY_PUB, challengeSig: new Uint8Array(64), challengeRotation: new Uint8Array(0),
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
    socket.onAuthInit = (init) => {
      expectAuthInitV2(init);
      socket.sendChallenge(invalid);
    };
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD);
    await expect(attempt).rejects.toBeInstanceOf(ChallengeLayoutError);
    expect(argon).not.toHaveBeenCalled();
    expectOnlyAuthInitAfterChallenge(socket);
  });

  it('rejects a valid rogue signer against a configured pin before proof (N1)', async () => {
    const platform = makeFakePlatform(); const socket = new FakeSocket(); const framer = new WsFramer(socket);
    const argon = vi.fn(platform.argon2id); platform.argon2id = argon;
    const nonce: Uint8Array = platform.randomBytes(32);
    socket.onAuthInit = (init) => {
      expectAuthInitV2(init);
      socket.sendChallenge(challengeFrame({}, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), new Uint8Array(nonce)));
    };
    const wrongPin = new Uint8Array(32).fill(0x77);
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD, undefined, undefined, wrongPin);
    expect(readAuthInit(socket).version).toBe(2);
    await expect(attempt).rejects.toBeInstanceOf(ServerIdentityChangedError);
    expectOnlyAuthInitAfterChallenge(socket);
    expect(argon).not.toHaveBeenCalled();
  });
  it('rejects an invalid challenge signature before Argon2id and proof (N2)', async () => {
    const socket = new FakeSocket(); const framer = new WsFramer(socket); const platform = makeFakePlatform();
    const argon = vi.fn(platform.argon2id); platform.argon2id = argon;
    const actualBody = challengeFrame({}, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), platform.randomBytes(32));
    const decoded = decode(actualBody) as unknown[]; (decoded[7] as Uint8Array)[0] ^= 1;
    socket.onAuthInit = (init) => {
      expectAuthInitV2(init);
      socket.sendChallenge(encode(decoded));
    };
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD, undefined, undefined, fakeSha256(TEST_IDENTITY_PUB));
    await expect(attempt).rejects.toBeInstanceOf(ServerIdentityChangedError);
    expectOnlyAuthInitAfterChallenge(socket);
    expect(argon).not.toHaveBeenCalled();
    expect(readAuthInit(socket).version).toBe(2);
  });
  it.each([
    { name: 'N4 nonce', field: 'nonce' },
    { name: 'N5 salt', field: 'salt' },
    { name: 'N6 KDF parameter', field: 'kdf' },
    { name: 'N7a transport', field: 'transport' },
    { name: 'N7b binding', field: 'binding' },
  ])('rejects a valid signature with a substituted $name transcript field before Argon2/proof', async ({ field }) => {
    const platform = makeFakePlatform();
    const socket = new FakeSocket();
    const framer = new WsFramer(socket);
    const argon = vi.fn(platform.argon2id);
    platform.argon2id = argon;
    const actualNonce: Uint8Array = platform.randomBytes(32);
    const actualFields = { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time,
      parallelism: KDF.parallelism, argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE };
    const signedNonce = field === 'nonce' ? Uint8Array.from(actualNonce, (byte, i) => i === 0 ? byte ^ 1 : byte) : actualNonce;
    const signedFields = {
      ...actualFields,
      salt: field === 'salt' ? Uint8Array.from(SALT, (byte, i) => i === 0 ? byte ^ 1 : byte) : SALT,
      memoryKb: KDF.memoryKb + (field === 'kdf' ? 1 : 0),
    };
    const signedTransport = field === 'transport' ? TRANSPORT_KIND_UNIX : 0x02;
    const signedBinding = field === 'binding' ? BINDING_MODE_NONE : BINDING_MODE_TLS_NO_EXPORT;
    const identityInput = challengeIdentityInput(
      signedNonce, signedFields, signedTransport, signedBinding, fakeSha256(TEST_IDENTITY_PUB),
    );
    const challengeSignature = signEd25519(identityInput, TEST_IDENTITY_SEED);
    const actualIdentityInput = challengeIdentityInput(
      actualNonce, actualFields, 0x02, BINDING_MODE_TLS_NO_EXPORT, fakeSha256(TEST_IDENTITY_PUB),
    );
    expect(ed.verify(challengeSignature, identityInput, TEST_IDENTITY_PUB, { zip215: false })).toBe(true);
    expect(ed.verify(challengeSignature, actualIdentityInput, TEST_IDENTITY_PUB, { zip215: false })).toBe(false);
    socket.onAuthInit = (init) => {
      expectAuthInitV2(init);
      socket.sendChallenge(encode(serverChallenge(2, {
        ...actualFields,
        serverPubKey: TEST_IDENTITY_PUB,
        challengeSig: challengeSignature,
        challengeRotation: new Uint8Array(0),
      })));
    };
    const actualBinding: ChannelBinding = {
      transportKind: 0x02,
      bindingMode: BINDING_MODE_TLS_NO_EXPORT,
      exporter: new Uint8Array(32),
    };
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD, actualBinding);
    await expect(attempt).rejects.toBeInstanceOf(ServerIdentityChangedError);
    expectOnlyAuthInitAfterChallenge(socket);
    expect(argon).not.toHaveBeenCalled();
    expect(readAuthInit(socket).version).toBe(2);
  });

  it('rejects a valid challenge signature for a different local TLS exporter before proof (N8)', async () => {
    const platform = makeFakePlatform(); const socket = new FakeSocket(); const framer = new WsFramer(socket);
    const argon = vi.fn(platform.argon2id); platform.argon2id = argon;
    const nonce: Uint8Array = platform.randomBytes(32);
    const fields = { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time,
      parallelism: KDF.parallelism, argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE };
    const localExporter = new Uint8Array(32).fill(0x22);
    const signedExporter = new Uint8Array(32).fill(0x11);
    const signatureInput = challengeIdentityInput(nonce, fields, 0x01, BINDING_MODE_TLS_EXPORTER,
      fakeSha256(TEST_IDENTITY_PUB), signedExporter);
    const challengeSignature = signEd25519(signatureInput, TEST_IDENTITY_SEED);
    expect(ed.verify(challengeSignature, signatureInput, TEST_IDENTITY_PUB, { zip215: false })).toBe(true);
    expect(ed.verify(challengeSignature, challengeIdentityInput(nonce, fields, 0x01, BINDING_MODE_TLS_EXPORTER,
      fakeSha256(TEST_IDENTITY_PUB), localExporter), TEST_IDENTITY_PUB, { zip215: false })).toBe(false);
    socket.onAuthInit = (init) => {
      expectAuthInitV2(init);
      socket.sendChallenge(encode(serverChallenge(2, {
        ...fields, serverPubKey: TEST_IDENTITY_PUB,
        challengeSig: challengeSignature, challengeRotation: new Uint8Array(0),
      })));
    };
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD, {
      transportKind: 0x01, bindingMode: BINDING_MODE_TLS_EXPORTER, exporter: localExporter,
    });
    await expect(attempt).rejects.toBeInstanceOf(ServerIdentityChangedError);
    expectOnlyAuthInitAfterChallenge(socket);
    expect(argon).not.toHaveBeenCalled();
    expect(readAuthInit(socket).version).toBe(2);
  });

  it('accepts a valid challenge signature with a nonzero local TLS exporter (P1)', async () => {
    const platform = makeFakePlatform(); const socket = new FakeSocket(); const framer = new WsFramer(socket);
    const argon = vi.fn(platform.argon2id); platform.argon2id = argon;
    const nonce: Uint8Array = platform.randomBytes(32);
    const fields = { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time,
      parallelism: KDF.parallelism, argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE };
    const exporter = new Uint8Array(32).fill(0x22);
    const signatureInput = challengeIdentityInput(nonce, fields, 0x01, BINDING_MODE_TLS_EXPORTER,
      fakeSha256(TEST_IDENTITY_PUB), exporter);
    socket.pushFrame(encode(serverChallenge(2, {
      ...fields, serverPubKey: TEST_IDENTITY_PUB,
      challengeSig: signEd25519(signatureInput, TEST_IDENTITY_SEED), challengeRotation: new Uint8Array(0),
    })));
    socket.pushFrame(encode({ error: 'fixture complete' }));
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD, {
      transportKind: 0x01, bindingMode: BINDING_MODE_TLS_EXPORTER, exporter,
    });
    await expect(attempt).rejects.toThrow('authentication failed: fixture?complete');
    expect(argon).toHaveBeenCalledTimes(1);
    expect(socket.sent).toHaveLength(2);
    expect(decode(socket.sent[1].subarray(4))).toHaveProperty('client_proof');
  });

  it('round-trips a clean close before challenge as HandshakeVersionMismatchError', async () => {
    const socket = new FakeSocket(); const framer = new WsFramer(socket);
    const pending = runHandshake(makeFakePlatform(), framer, USERNAME, PASSWORD);
    socket.simulateClose();
    await expect(pending).rejects.toBeInstanceOf(HandshakeVersionMismatchError);
  });

  it('rejects partial-frame closure as a non-clean truncated-frame error', async () => {
    const socket = new FakeSocket(); const framer = new WsFramer(socket);
    const pending = runHandshake(makeFakePlatform(), framer, USERNAME, PASSWORD);
    socket.pushRaw(new Uint8Array([0, 0, 0, 12, 0x99]));
    socket.simulateClose();
    await expect(pending).rejects.not.toBeInstanceOf(HandshakeVersionMismatchError);
  });

  it('reports a clean close before challenge as a refused login', async () => {
    const socket = new FakeSocket(); const framer = new WsFramer(socket);
    const attempt = runHandshake(makeFakePlatform(), framer, USERNAME, PASSWORD);
    socket.simulateClose();
    await expect(attempt).rejects.toBeInstanceOf(HandshakeVersionMismatchError);
    await expect(attempt).rejects.toThrow('login refused before the challenge');
    expect(readAuthInit(socket).version).toBe(2);
    expect(socket.sent).toHaveLength(1);
  });
  it('rejects MessagePack trailing bytes as ChallengeLayoutError', async () => {
    const platform = makeFakePlatform(); const socket = new FakeSocket(); const framer = new WsFramer(socket);
    const nonce: Uint8Array = platform.randomBytes(32);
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

    const fields: { salt: Uint8Array; memoryKb: number; time: number; parallelism: number; argon2Version: number; serverNonce: Uint8Array } = { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time,
      parallelism: KDF.parallelism, argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE };
    const sessionId = new Uint8Array(32).fill(0x01);
    const expiresAtNs = BigInt('1830000000000000000');
    const challenge = signedChallengeFrame(expectedClientNonce, fields, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), TEST_IDENTITY_SEED);
    socket.pushFrame(challenge.body);
    socket.pushFrame(authOkBody(serverSig, challenge.publicKey, sessionId, expiresAtNs));

    const result = await runHandshake(runPlatform, framer, USERNAME, PASSWORD);

    expect(readAuthInit(socket).version).toBe(2);
    expect(result.serverPubKey).toEqual(challenge.publicKey);
    expect(result.expiresAtNs).toBe(expiresAtNs);
    expect(typeof result.expiresAtNs).toBe('bigint');
    expect(result.serverQueryVersion).toBe(0);
    expect(result.clientKey).toBeInstanceOf(Uint8Array);
    expect(result.clientKey.length).toBe(32);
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

    const unixBinding: ChannelBinding = { transportKind: TRANSPORT_KIND_UNIX, bindingMode: BINDING_MODE_NONE, exporter: new Uint8Array(32) };
    const result = await runHandshake(
      runPlatform, framer, USERNAME, PASSWORD, unixBinding,
    );
    expect(result.sessionId).toEqual(sessionId);
    const sentInit = readAuthInit(socket);
    expect(sentInit.version).toBe(2);
    expect(sentInit.binding_mode).toBe(BINDING_MODE_NONE);
    expect(sentInit.binding_mode).not.toBe(BINDING_MODE_TLS_NO_EXPORT);
  });

  it('rejects a server_signature computed for the wrong binding profile after sending client proof', async () => {
    const platform = makeFakePlatform(); const socket = new FakeSocket(); const framer = new WsFramer(socket);
    const expectedClientNonce = platform.randomBytes(32);
    const wrongServerSig = computeServerSignature(
      platform, USERNAME, PASSWORD, expectedClientNonce, SALT, KDF, SERVER_NONCE,
      0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32).fill(0x01),
    );
    const unixBody = signedChallengeFrame(expectedClientNonce, { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism, argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE }, TRANSPORT_KIND_UNIX, BINDING_MODE_NONE, new Uint8Array(32), TEST_IDENTITY_SEED);
    socket.pushFrame(unixBody.body);
    socket.pushFrame(encode([wrongServerSig, unixBody.publicKey, new Uint8Array(64), new Uint8Array(32), 1n]));
    await expect(runHandshake(platform, framer, USERNAME, PASSWORD, { transportKind: TRANSPORT_KIND_UNIX, bindingMode: BINDING_MODE_NONE, exporter: new Uint8Array(32) }))
      .rejects.toThrow(/server signature verification failed/);
    expect(socket.sent).toHaveLength(2); // Final-signature verification occurs after auth_init and client_proof.
  });

  it('rejects a server_signature computed for a different transcript exporter after the proof is sent', async () => {
    const platform = makeFakePlatform(); const socket = new FakeSocket(); const framer = new WsFramer(socket);
    const nonce: Uint8Array = platform.randomBytes(32); const exporter = new Uint8Array(32).fill(0x22);
    const binding: ChannelBinding = { transportKind: 0x01, bindingMode: 0x01, exporter: new Uint8Array(exporter) };
    const sig = computeServerSignature(platform, USERNAME, PASSWORD, nonce, SALT, KDF, SERVER_NONCE, 0x01, 0x01, new Uint8Array(32).fill(0x11));
    const challenge = signedChallengeFrame(nonce, { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism, argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE }, 0x01, 0x01, exporter, TEST_IDENTITY_SEED);
    socket.pushFrame(challenge.body); socket.pushFrame(encode([sig, challenge.publicKey, new Uint8Array(64), new Uint8Array(32), 1n]));
    await expect(runHandshake(platform, framer, USERNAME, PASSWORD, binding)).rejects.toThrow(/server signature verification failed/);
    expect(socket.sent).toHaveLength(2); // auth_init and client_proof: the server signature is verified last.
  });

  it('returns a 32-byte clientKey and ignores auth_ok resumption slots 5/6', async () => {
    const platform = makeFakePlatform(); const socket = new FakeSocket(); const framer = new WsFramer(socket);
    const nonce: Uint8Array = platform.randomBytes(32); const sessionId = new Uint8Array(32).fill(5);
    const expiresAtNs = 1234567890123456789n;
    // Non-empty bytes + integer in the old resumption slots 5/6.
    const ticketBytes = new Uint8Array([1, 2, 3]); const ticketExpires = 9999999999999999999n;
    const signature = computeServerSignature(platform, USERNAME, PASSWORD, nonce, SALT, KDF, SERVER_NONCE);
    const challenge = signedChallengeFrame(nonce, { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism, argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE }, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), TEST_IDENTITY_SEED);
    socket.pushFrame(challenge.body);
    socket.pushFrame(authOkBody(signature, challenge.publicKey, sessionId, expiresAtNs, [ticketBytes, ticketExpires]));
    const result = await runHandshake(platform, framer, USERNAME, PASSWORD);
    expect(readAuthInit(socket).version).toBe(2);
    expect(result.clientKey).toBeInstanceOf(Uint8Array);
    expect(result.clientKey.length).toBe(32);
    // Resumption is gone: no property may surface from auth_ok slots 5/6.
    expect(Object.keys(result)).not.toContain('resumptionTicket');
    expect(Object.keys(result)).not.toContain('resumptionExpiresAtNs');
    expect(result.serverPubKey).toEqual(challenge.publicKey);
    expect(result.sessionId).toEqual(sessionId);
    expect(result.expiresAtNs).toBe(expiresAtNs);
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

    // auth_init must be a POSITIONAL array of exactly 4 elements (never a map).
    const raw = decode(socket.sent[0].subarray(4)) as unknown;
    expect(Array.isArray(raw)).toBe(true);
    expect((raw as unknown[]).length).toBe(4);
    expect(typeof (raw as unknown[])[0]).toBe('string');
    expect((raw as unknown[])[1]).toBeInstanceOf(Uint8Array);
    expect(Number.isInteger((raw as unknown[])[2])).toBe(true);
    expect(Number.isInteger((raw as unknown[])[3])).toBe(true);

    const init = readAuthInit(socket);
    expect(init.user).toBe(USERNAME.normalize('NFC'));
    expect(init.client_nonce).toBeInstanceOf(Uint8Array);
    expect(init.client_nonce.length).toBe(32);
    expect(init.binding_mode).toBe(BINDING_MODE_TLS_NO_EXPORT);
    expect(init.version).toBe(2);
  });

  it('asserts the v2 hello version on a completed happy-path handshake', async () => {
    const socket = new FakeSocket(); const framer = new WsFramer(socket); const platform = makeFakePlatform();
    const nonce: Uint8Array = platform.randomBytes(32);
    const signature = computeServerSignature(platform, USERNAME, PASSWORD, nonce, SALT, KDF, SERVER_NONCE);
    const challenge = signedChallengeFrame(nonce, { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism, argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE }, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), TEST_IDENTITY_SEED);
    socket.pushFrame(challenge.body); socket.pushFrame(authOkBody(signature, challenge.publicKey, new Uint8Array(32), 1n));
    await runHandshake(platform, framer, USERNAME, PASSWORD);
    expect(readAuthInit(socket).version).toBe(2);
  });



  it('rejects when memory_kb exceeds 262144', async () => {
    const socket = new FakeSocket(); const framer = new WsFramer(socket); const platform = makeFakePlatform();
    const argon = vi.fn(platform.argon2id); platform.argon2id = argon;
    socket.pushFrame(challengeFrame({ memoryKb: 262145 }, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), new Uint8Array(platform.randomBytes(32))));
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD);
    await expect(attempt).rejects.toThrow('kdf_params_rejected');
    expect(argon).not.toHaveBeenCalled(); expect(readAuthInit(socket).version).toBe(2); expect(socket.sent).toHaveLength(1);
  });

  it('rejects when time exceeds 8', async () => {
    const socket = new FakeSocket(); const framer = new WsFramer(socket); const platform = makeFakePlatform();
    const argon = vi.fn(platform.argon2id); platform.argon2id = argon;
    socket.pushFrame(challengeFrame({ time: 9 }, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), new Uint8Array(platform.randomBytes(32))));
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD);
    await expect(attempt).rejects.toThrow('kdf_params_rejected'); expect(argon).not.toHaveBeenCalled();
    expect(readAuthInit(socket).version).toBe(2); expect(socket.sent).toHaveLength(1);
  });

  it('rejects when parallelism exceeds 8', async () => {
    const socket = new FakeSocket(); const framer = new WsFramer(socket); const platform = makeFakePlatform();
    const argon = vi.fn(platform.argon2id); platform.argon2id = argon;
    socket.pushFrame(challengeFrame({ parallelism: 9 }, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), new Uint8Array(platform.randomBytes(32))));
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD);
    await expect(attempt).rejects.toThrow('kdf_params_rejected'); expect(argon).not.toHaveBeenCalled();
    expect(readAuthInit(socket).version).toBe(2); expect(socket.sent).toHaveLength(1);
  });

  it('rejects when argon2_version is not 0x13', async () => {
    const socket = new FakeSocket(); const framer = new WsFramer(socket); const platform = makeFakePlatform();
    const argon = vi.fn(platform.argon2id); platform.argon2id = argon;
    socket.pushFrame(challengeFrame({ argon2Version: 0x10 }, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), new Uint8Array(platform.randomBytes(32))));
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
    const nonce: Uint8Array = platform.randomBytes(32);
    const rejected = challengeFrame(override, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), new Uint8Array(nonce));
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
      const nonce: Uint8Array = platform.randomBytes(32);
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
    const nonce: Uint8Array = platform.randomBytes(32);
    socket.pushFrame(challengeFrame({ salt: new Uint8Array(15) }, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), new Uint8Array(nonce)));
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD);
    await expect(attempt).rejects.toBeInstanceOf(ChallengeLayoutError);
    expect(readAuthInit(socket).version).toBe(2); expect(socket.sent).toHaveLength(1);
  });

  it('rejects when server_nonce length is not 32', async () => {
    const platform = makeFakePlatform(); const socket = new FakeSocket(); const framer = new WsFramer(socket);
    const nonce: Uint8Array = platform.randomBytes(32);
    socket.pushFrame(challengeFrame({ serverNonce: new Uint8Array(31) }, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), new Uint8Array(nonce)));
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD);
    await expect(attempt).rejects.toBeInstanceOf(ChallengeLayoutError);
    expect(readAuthInit(socket).version).toBe(2); expect(socket.sent).toHaveLength(1);
  });

  // ─── auth_ok validation error paths ────────────────────────────────────

  it('rejects when verifyServerSignature fails (MITM)', async () => {
    const platform = makeFakePlatform(); const socket = new FakeSocket(); const framer = new WsFramer(socket);
    const nonce: Uint8Array = platform.randomBytes(32);
    const signature = computeServerSignature(platform, USERNAME, PASSWORD, nonce, SALT, KDF, SERVER_NONCE);
    const challenge = signedChallengeFrame(nonce, { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism, argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE }, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), TEST_IDENTITY_SEED);
    socket.pushFrame(challenge.body);
    socket.pushFrame(authOkBody(new Uint8Array(32).fill(0xde), challenge.publicKey, new Uint8Array(32), BigInt(1)));
    await expect(runHandshake(platform, framer, USERNAME, PASSWORD)).rejects.toThrow(/server signature verification failed \(MITM\?\)/);
  });

  it('rejects auth_ok key continuity mismatch before accepting handshake', async () => {
    const platform = makeFakePlatform(); const socket = new FakeSocket(); const framer = new WsFramer(socket);
    const nonce: Uint8Array = platform.randomBytes(32);
    const signature = computeServerSignature(platform, USERNAME, PASSWORD, nonce, SALT, KDF, SERVER_NONCE);
    const challenge = signedChallengeFrame(nonce, { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism, argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE }, 0x02, BINDING_MODE_TLS_NO_EXPORT, new Uint8Array(32), TEST_IDENTITY_SEED);
    socket.onAuthInit = (init) => {
      expectAuthInitV2(init);
      socket.sendChallenge(challenge.body);
      socket.pushFrame(authOkBody(signature, new Uint8Array(32).fill(0x99), new Uint8Array(32), BigInt(1)));
    };
    const attempt = runHandshake(platform, framer, USERNAME, PASSWORD);
    await expect(attempt).rejects.toBeInstanceOf(ServerIdentityChangedError);
    // auth_ok continuity is checked after SCRAM proof by protocol order; the
    // peer sink confirms exactly auth_init + client_proof, with no later frame.
    expect(socket.challengeDelivered).toBe(true);
    const received = peerFrames(socket);
    expect(received).toHaveLength(2);
    expectAuthInitV2(decode(received[0]!));
    expect(decode(received[1]!)).toHaveProperty('client_proof');
  });

  it('rejects when session_id length is not 32', async () => {
    const platform = makeFakePlatform(); const socket = new FakeSocket(); const framer = new WsFramer(socket);
    const nonce: Uint8Array = platform.randomBytes(32);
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
    // `printableServerCode` keeps only letters, digits and `_-.`: the space
    // becomes `?`.
    await expect(p).rejects.toThrow('authentication failed: bad?creds');
  });

  // Old code put the server's word into the error message as it came.
  it('cuts and cleans a hostile server word in the msg4 error map', async () => {
    const { p } = buildHandshake({
      authOkBody: encode({ error: 'bad\u001b[2J\n' + 'x'.repeat(200) }),
    });
    // The whole message: nothing past the cut.
    await expect(p).rejects.toHaveProperty('message', `authentication failed: bad??2J?${'x'.repeat(56)}`);
  });
});
