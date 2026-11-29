/* Challenge identity and wire-layout regression vectors. */
import { describe, it, expect, vi } from 'vitest';
import type { Socket, Platform, Argon2Params } from '../../../support/platform.js';
import { WsFramer, encode, decode } from '../../framing.js';
import { runHandshake } from '../../protocol.js';
import { ChallengeLayoutError, ServerIdentityChangedError } from '../../../support/errors.js';
import { serverChallenge } from '../../../support/__tests__/challenge-fixtures.js';
import * as ed from '@noble/ed25519';
import { sha512 } from '@noble/hashes/sha512';
import { sha256 } from '@noble/hashes/sha256';
import { readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { verifyChallengeIdentity, buildAuthMessage, ARGON2_VERSION_13, BINDING_MODE_TLS_NO_EXPORT } from '../../scram.js';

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

function readAuthInit(socket: { sent: Uint8Array[] }): { version: number } {
  return decode(socket.sent[0]!.subarray(4)) as { version: number };
}

function signEd25519(message: Uint8Array, seed: Uint8Array): Uint8Array {
  const messageCopy: Uint8Array<ArrayBuffer> = Uint8Array.from(message);
  const seedCopy: Uint8Array<ArrayBuffer> = Uint8Array.from(seed);
  return ed.sign(messageCopy, seedCopy);
}

const vectorDir = resolve(dirname(fileURLToPath(import.meta.url)), '../../../../../../../../crates/net/shamir-connect/test-vectors');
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

  simulateClose(err?: Error): void {
    this._closed = true;
    this.closeHandler(err);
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
  clientNonce = new Uint8Array(32).map((_, i) => (i * 31 + 7) & 0xff),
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
    const chunks: Uint8Array[] = [new TextEncoder().encode('SHAMIR-CHALLENGE-ID-v1'), pubKeyHash, clientNonce, serverNonce, salt,
      u32be(input.memory_kb), u32be(input.time), u32be(input.parallelism),
      Uint8Array.of(input.argon2_version, input.transport_kind, input.binding_mode), exporter];
    const transcript = new Uint8Array(chunks.reduce((total, chunk) => total + chunk.length, 0));
    let offset = 0;
    for (const chunk of chunks) { transcript.set(chunk, offset); offset += chunk.length; }
    const signature = signEd25519(transcript, seed);
    expect(toHex(transcript)).toBe(expected.challenge_identity_input_hex);
    expect(toHex(serverPubKey)).toBe(expected.server_pub_key_hex);
    expect(toHex(pubKeyHash)).toBe(expected.server_pub_key_sha256_hex);
    expect(toHex(signature)).toBe(expected.challenge_sig_hex);
    expect(ed.verify(fixtureHex(expected.challenge_sig_hex), fixtureHex(expected.challenge_identity_input_hex), fixtureHex(expected.server_pub_key_hex), { zip215: false })).toBe(true);
    const smallOrderR = new Uint8Array(64);
    smallOrderR[0] = 1;
    expect(() => verifyChallengeIdentity({ ...makeFakePlatform(), sha256: (bytes) => new Uint8Array(sha256(bytes)) }, {
      serverPubKey, challengeSig: smallOrderR, clientNonce, serverNonce, salt,
      kdf: { memoryKb: input.memory_kb, time: input.time, parallelism: input.parallelism, argon2Version: input.argon2_version },
      transportKind: input.transport_kind, bindingMode: input.binding_mode, tlsExporterOrZeros: exporter,
    })).toThrow(ServerIdentityChangedError);
    const smallOrderA = new Uint8Array(32);
    smallOrderA[0] = 1;
    expect(() => verifyChallengeIdentity({ ...makeFakePlatform(), sha256: (bytes) => new Uint8Array(sha256(bytes)) }, {
      serverPubKey: smallOrderA, challengeSig: fixtureHex(expected.challenge_sig_hex), clientNonce, serverNonce, salt,
      kdf: { memoryKb: input.memory_kb, time: input.time, parallelism: input.parallelism, argon2Version: input.argon2_version },
      transportKind: input.transport_kind, bindingMode: input.binding_mode, tlsExporterOrZeros: exporter,
    })).toThrow(ServerIdentityChangedError);
    const nonCanonicalA = new Uint8Array(32).fill(0xff);
    expect(() => verifyChallengeIdentity({ ...makeFakePlatform(), sha256: (bytes) => new Uint8Array(sha256(bytes)) }, {
      serverPubKey: nonCanonicalA, challengeSig: fixtureHex(expected.challenge_sig_hex), clientNonce, serverNonce, salt,
      kdf: { memoryKb: input.memory_kb, time: input.time, parallelism: input.parallelism, argon2Version: input.argon2_version },
      transportKind: input.transport_kind, bindingMode: input.binding_mode, tlsExporterOrZeros: exporter,
    })).toThrow(ServerIdentityChangedError);
    const nonCanonicalScalar = Uint8Array.from(fixtureHex(expected.challenge_sig_hex));
    nonCanonicalScalar.fill(0xff, 32);
    expect(() => verifyChallengeIdentity({ ...makeFakePlatform(), sha256: (bytes) => new Uint8Array(sha256(bytes)) }, {
      serverPubKey, challengeSig: nonCanonicalScalar, clientNonce, serverNonce, salt,
      kdf: { memoryKb: input.memory_kb, time: input.time, parallelism: input.parallelism, argon2Version: input.argon2_version },
      transportKind: input.transport_kind, bindingMode: input.binding_mode, tlsExporterOrZeros: exporter,
    })).toThrow(ServerIdentityChangedError);

    const platform: Platform = { ...makeFakePlatform(), sha256: (bytes) => new Uint8Array(sha256(bytes)) };
    verifyChallengeIdentity(platform, {
      serverPubKey, challengeSig: fixtureHex(expected.challenge_sig_hex), clientNonce, serverNonce, salt,
      kdf: { memoryKb: input.memory_kb, time: input.time, parallelism: input.parallelism, argon2Version: input.argon2_version },
      transportKind: input.transport_kind, bindingMode: input.binding_mode, tlsExporterOrZeros: exporter,
      trustedPin: fixtureHex(expected.server_pub_key_sha256_hex),
    });
  });

  it('checks challenge identity chain and deadline against a pinned previous key', () => {
    const previousSeed = new Uint8Array(32).fill(0x28);
    const previousPub = ed.getPublicKey(previousSeed);
    const currentPub = ed.getPublicKey(TEST_IDENTITY_SEED);
    const nowNs = BigInt(Date.now()) * 1_000_000n;
    const deadline = nowNs + 60_000_000_000n;
    const rotationInput = new Uint8Array([
      ...new TextEncoder().encode('SHAMIR-ROTATE-PROOF-v1'),
      ...fakeSha256(previousPub), ...currentPub,
      ...Array.from({ length: 8 }, (_, i) => Number((deadline >> BigInt((7 - i) * 8)) & 0xffn)),
    ]);
    const chain = { previousPub, transitionUntilNs: deadline, rotationProof: signEd25519(rotationInput, previousSeed) };
    const clientNonce = new Uint8Array(32).fill(0x31);
    const serverNonce = new Uint8Array(32).fill(0x32);
    const salt = new Uint8Array(16).fill(0x33);
    const challengeSig = signEd25519(challengeIdentityInput(clientNonce,
      { salt, serverNonce, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism, argon2Version: KDF.argon2Version },
      2, BINDING_MODE_TLS_NO_EXPORT, fakeSha256(currentPub)), TEST_IDENTITY_SEED);
    const platform = makeFakePlatform();
    verifyChallengeIdentity(platform, {
      serverPubKey: currentPub, challengeSig, clientNonce,
      serverNonce, salt, kdf: KDF,
      transportKind: 2, bindingMode: BINDING_MODE_TLS_NO_EXPORT, tlsExporterOrZeros: new Uint8Array(32),
      trustedPin: fakeSha256(previousPub), rotation: chain,
    });
  });

  it('rejects invalid rotation deadline windows as identity changes', () => {
    const previousSeed = new Uint8Array(32).fill(0x28);
    const previousPub = ed.getPublicKey(previousSeed);
    const currentPub = ed.getPublicKey(TEST_IDENTITY_SEED);
    const platform = makeFakePlatform();
    const clientNonce = new Uint8Array(32).fill(0x31);
    const serverNonce = new Uint8Array(32).fill(0x32);
    const salt = new Uint8Array(16).fill(0x33);
    const deadline = BigInt(Date.now()) * 1_000_000n - 1n;
    const rotationInput = new Uint8Array([
      ...new TextEncoder().encode('SHAMIR-ROTATE-PROOF-v1'), ...fakeSha256(previousPub), ...currentPub,
      ...Array.from({ length: 8 }, (_, i) => Number((deadline >> BigInt((7 - i) * 8)) & 0xffn)),
    ]);
    const challengeSig = signEd25519(challengeIdentityInput(clientNonce,
      { salt, serverNonce, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism, argon2Version: KDF.argon2Version },
      2, BINDING_MODE_TLS_NO_EXPORT, fakeSha256(currentPub)), TEST_IDENTITY_SEED);
    expect(() => verifyChallengeIdentity(platform, {
      serverPubKey: currentPub, challengeSig, clientNonce,
      serverNonce, salt, kdf: KDF,
      transportKind: 2, bindingMode: BINDING_MODE_TLS_NO_EXPORT, tlsExporterOrZeros: new Uint8Array(32),
      trustedPin: fakeSha256(previousPub),
      rotation: { previousPub, transitionUntilNs: deadline, rotationProof: signEd25519(rotationInput, previousSeed) },
    })).toThrow(ServerIdentityChangedError);
  });

  it('rejects non-strict rotation proofs, excessive windows, and mismatched anchors', () => {
    const previousSeed = new Uint8Array(32).fill(0x28);
    const previousPub = ed.getPublicKey(previousSeed);
    const currentPub = ed.getPublicKey(TEST_IDENTITY_SEED);
    const platform = makeFakePlatform();
    const clientNonce = new Uint8Array(32).fill(0x31);
    const serverNonce = new Uint8Array(32).fill(0x32);
    const salt = new Uint8Array(16).fill(0x33);
    const nowNs = BigInt(Date.now()) * 1_000_000n;
    const signProof = (deadline: bigint) => signEd25519(new Uint8Array([
      ...new TextEncoder().encode('SHAMIR-ROTATE-PROOF-v1'), ...fakeSha256(previousPub), ...currentPub,
      ...Array.from({ length: 8 }, (_, i) => Number((deadline >> BigInt((7 - i) * 8)) & 0xffn)),
    ]), previousSeed);
    const challengeSig = signEd25519(challengeIdentityInput(clientNonce,
      { salt, serverNonce, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism, argon2Version: KDF.argon2Version },
      2, BINDING_MODE_TLS_NO_EXPORT, fakeSha256(currentPub)), TEST_IDENTITY_SEED);
    const input = {
      serverPubKey: currentPub, challengeSig, clientNonce, serverNonce, salt, kdf: KDF,
      transportKind: 2, bindingMode: BINDING_MODE_TLS_NO_EXPORT, tlsExporterOrZeros: new Uint8Array(32),
      trustedPin: fakeSha256(previousPub),
    };
    const deadline = nowNs + 60_000_000_000n;
    const invalidR = signProof(deadline); invalidR.fill(0, 0, 32); invalidR[0] = 1;
    expect(() => verifyChallengeIdentity(platform, { ...input, rotation: { previousPub, transitionUntilNs: deadline, rotationProof: invalidR } }))
      .toThrow(ServerIdentityChangedError);
    const tooFar = (7n * 24n * 60n * 60n + 60n * 60n + 1n) * 1_000_000_000n;
    const excessiveDeadline = nowNs + tooFar;
    expect(() => verifyChallengeIdentity(platform, { ...input, rotation: { previousPub, transitionUntilNs: excessiveDeadline, rotationProof: signProof(excessiveDeadline) } }))
      .toThrow(ServerIdentityChangedError);
    expect(() => verifyChallengeIdentity(platform, { ...input, trustedPin: fakeSha256(new Uint8Array(32).fill(0x44)), rotation: {
      previousPub, transitionUntilNs: deadline, rotationProof: signProof(deadline),
    } })).toThrow(ServerIdentityChangedError);
  });
  it('rejects malformed rotation layout even when the direct key pin matches', async () => {
    const platform = makeFakePlatform();
    const socket = new FakeSocket();
    const framer = new WsFramer(socket);
    const argon = vi.fn(platform.argon2id);
    platform.argon2id = argon;
    const clientNonce: Uint8Array = platform.randomBytes(32);
    const fields = { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time,
      parallelism: KDF.parallelism, argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE };
    const identityInput = challengeIdentityInput(clientNonce, fields, 0x02, BINDING_MODE_TLS_NO_EXPORT, fakeSha256(TEST_IDENTITY_PUB));
    socket.pushFrame(encode(serverChallenge(2, { ...fields, serverPubKey: TEST_IDENTITY_PUB,
      challengeSig: signEd25519(identityInput, TEST_IDENTITY_SEED), challengeRotation: Uint8Array.of(0x81) })));
    const attempt = runHandshake(platform, framer, VECTOR_USERNAME, VECTOR_PASSWORD, undefined, undefined, fakeSha256(TEST_IDENTITY_PUB));
    await expect(attempt).rejects.toBeInstanceOf(ChallengeLayoutError);
    expect(argon).not.toHaveBeenCalled();
    expect(readAuthInit(socket).version).toBe(2);
    expect(socket.sent).toHaveLength(1);
  });

  it('accepts a valid previous-pin rotation on wire, then leaves final continuity to session open', async () => {
    const platform = makeFakePlatform();
    const previousSeed = new Uint8Array(32).fill(0x28);
    const previousPub = ed.getPublicKey(previousSeed);
    const currentPub = ed.getPublicKey(TEST_IDENTITY_SEED);
    const nonce: Uint8Array = platform.randomBytes(32);
    const fields = { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism,
      argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE };
    const deadline = BigInt(Date.now()) * 1_000_000n + 60_000_000_000n;
    const proofInput = new Uint8Array([...new TextEncoder().encode('SHAMIR-ROTATE-PROOF-v1'), ...fakeSha256(previousPub), ...currentPub,
      ...Array.from({ length: 8 }, (_, i) => Number((deadline >> BigInt((7 - i) * 8)) & 0xffn))]);
    const proof = signEd25519(proofInput, previousSeed);
    const rotation = encode([previousPub, deadline, proof]);
    const challengeSig = signEd25519(challengeIdentityInput(nonce, fields, 2, BINDING_MODE_TLS_NO_EXPORT, fakeSha256(currentPub)), TEST_IDENTITY_SEED);
    const socket = new FakeSocket(); const framer = new WsFramer(socket);
    socket.pushFrame(encode(serverChallenge(2, { ...fields, serverPubKey: currentPub, challengeSig, challengeRotation: rotation })));
    const attempt = runHandshake(platform, framer, VECTOR_USERNAME, VECTOR_PASSWORD, undefined, undefined, fakeSha256(previousPub));
    socket.pushFrame(encode({ error: 'fixture complete' }));
    await expect(attempt).rejects.toThrow('authentication failed: fixture complete');
    expect(socket.sent).toHaveLength(2);
    expect(decode(socket.sent[1].subarray(4))).toHaveProperty('client_proof');
  });
  it.each([
    ['expired transition deadline', 'expired'],
    ['transition deadline beyond the maximum window', 'too-far-future'],
    ['invalid rotation proof', 'invalid-proof'],
    ['rotation proof with the wrong pinned anchor', 'wrong-anchor'],
  ])('rejects a wire rotation with %s before proof', async (_title, failure) => {
    const platform = makeFakePlatform();
    const socket = new FakeSocket();
    const framer = new WsFramer(socket);
    const argon = vi.fn(platform.argon2id);
    platform.argon2id = argon;
    const previousSeed = new Uint8Array(32).fill(0x28);
    const previousPub = ed.getPublicKey(previousSeed);
    const currentPub = ed.getPublicKey(TEST_IDENTITY_SEED);
    const nonce: Uint8Array = platform.randomBytes(32);
    const fields = { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism,
      argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE };
    const nowNs = BigInt(Date.now()) * 1_000_000n;
    const deadline = failure === 'expired' ? nowNs - 1n : failure === 'too-far-future'
      ? nowNs + (7n * 24n * 60n * 60n + 60n * 60n + 1n) * 1_000_000_000n
      : nowNs + 60_000_000_000n;
    const proofInput = new Uint8Array([...new TextEncoder().encode('SHAMIR-ROTATE-PROOF-v1'), ...fakeSha256(previousPub), ...currentPub,
      ...Array.from({ length: 8 }, (_, i) => Number((deadline >> BigInt((7 - i) * 8)) & 0xffn))]);
    const proof = signEd25519(proofInput, previousSeed);
    if (failure === 'invalid-proof') proof[0] ^= 0x01;
    const rotation = encode([previousPub, deadline, proof]);
    const identityInput = challengeIdentityInput(nonce, fields, 2, BINDING_MODE_TLS_NO_EXPORT, fakeSha256(currentPub));
    socket.pushFrame(encode(serverChallenge(2, { ...fields, serverPubKey: currentPub,
      challengeSig: signEd25519(identityInput, TEST_IDENTITY_SEED), challengeRotation: rotation })));
    const configuredPin = failure === 'wrong-anchor'
      ? fakeSha256(new Uint8Array(32).fill(0x44))
      : fakeSha256(previousPub);
    const attempt = runHandshake(platform, framer, VECTOR_USERNAME, VECTOR_PASSWORD, undefined, undefined, configuredPin);
    await expect(attempt).rejects.toBeInstanceOf(ServerIdentityChangedError);
    expect(argon).not.toHaveBeenCalled();
    expect(readAuthInit(socket).version).toBe(2);
    expect(socket.sent).toHaveLength(1);
  });

  it('accepts the canonical empty-rotation control', async () => {
    const platform = makeFakePlatform(); const socket = new FakeSocket(); const framer = new WsFramer(socket);
    const nonce: Uint8Array = platform.randomBytes(32);
    const fields = { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism,
      argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE };
    const publicKey = ed.getPublicKey(TEST_IDENTITY_SEED);
    const signature = signEd25519(challengeIdentityInput(nonce, fields, 2, BINDING_MODE_TLS_NO_EXPORT, fakeSha256(publicKey)), TEST_IDENTITY_SEED);
    const outer = encode(serverChallenge(2, { ...fields, serverPubKey: publicKey, challengeSig: signature, challengeRotation: new Uint8Array(0) }));
    socket.pushFrame(outer);
    const attempted = runHandshake(platform, framer, VECTOR_USERNAME, VECTOR_PASSWORD);
    socket.pushFrame(encode({ error: 'fixture complete' }));
    await expect(attempted).rejects.toThrow('authentication failed: fixture complete');
    expect(socket.sent).toHaveLength(2);
  });


  it('rejects the shared outer v2 vector layout error case before proof', async () => {
    const platform = makeFakePlatform(); const socket = new FakeSocket(); const framer = new WsFramer(socket);
    const argon = vi.fn(platform.argon2id); platform.argon2id = argon;
    const malformed = Uint8Array.from([0x80]);
    socket.pushFrame(malformed);
    await expect(runHandshake(platform, framer, VECTOR_USERNAME, VECTOR_PASSWORD)).rejects.toBeInstanceOf(ChallengeLayoutError);
    expect(argon).not.toHaveBeenCalled();
    expect(socket.sent).toHaveLength(1);
  });

  it.each(challengeLayoutVector.rows)('applies $name rotation-layout vector through a signed outer challenge ($expected)', async (row) => {
    const platform = makeFakePlatform();
    const socket = new FakeSocket();
    const framer = new WsFramer(socket);
    const nonce: Uint8Array = platform.randomBytes(32);
    const rotation: Uint8Array = fixtureHex(row.hex);
    const fields: { salt: Uint8Array; memoryKb: number; time: number; parallelism: number; argon2Version: number; serverNonce: Uint8Array } = {
      salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism,
      argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE,
    };
    const publicKey = ed.getPublicKey(TEST_IDENTITY_SEED);
    const identityInput = challengeIdentityInput(nonce, fields, 0x02, BINDING_MODE_TLS_NO_EXPORT, fakeSha256(publicKey));
    const outer = encode(serverChallenge(2, { ...fields, serverPubKey: publicKey, challengeSig: signEd25519(identityInput, TEST_IDENTITY_SEED), challengeRotation: rotation }));
    socket.pushFrame(outer);
    const argon = vi.fn(platform.argon2id);
    platform.argon2id = argon;
    const attempt = runHandshake(platform, framer, VECTOR_USERNAME, VECTOR_PASSWORD, undefined, undefined, fakeSha256(publicKey));
    // Empty inner vector is a blank outer bin, meaning no rotation chain.
    if (row.expected === 'accept' || row.name === 'empty') {
      socket.pushFrame(encode({ error: 'fixture complete' }));
      await expect(attempt).rejects.toThrow('authentication failed: fixture complete');
      expect(argon).toHaveBeenCalledTimes(1);
      expect(readAuthInit(socket).version).toBe(2);
      expect(socket.sent).toHaveLength(2);
      expect(decode(socket.sent[1].subarray(4))).toHaveProperty('client_proof');
    } else {
      await expect(attempt).rejects.toBeInstanceOf(ChallengeLayoutError);
      expect(argon).not.toHaveBeenCalled();
      expect(readAuthInit(socket).version).toBe(2);
      expect(socket.sent).toHaveLength(1);
    }
  });
});

