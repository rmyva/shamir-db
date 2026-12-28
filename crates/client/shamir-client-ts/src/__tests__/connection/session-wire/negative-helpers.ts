/**
 * Shared fixture material for the negative wire tests: crypto seeds, sample
 * grants, scripted key-login / reconnect peers, and cleanup. Not a test file.
 */

import { afterEach, expect } from 'vitest';
import { readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { WireStrictError } from '../../../core/support/wire-dict/primitives/errors.js';
import {
  decodeKeyLoginHello,
  buildKeyLoginHelloTranscript,
  buildKeyLoginChallengeTranscript,
  buildRotationProofInput,
} from '../../../session-wire/key_login.js';
import {
  encodeKeyLoginChallengeFrame,
} from '../../../session-wire/key_login.js';
import {
  encodeReconnectChallengeFrame,
  decodeReconnectRequest,
  buildReconnectChallengeTranscript,
} from '../../../session-wire/reconnect.js';
import {
  Ed25519Keypair,
  ed25519PublicKeyFromSeed,
  ed25519Sign,
  createMacHolderSigner,
  type Ed25519KeyHandle,
} from '../../../session-wire/credential.js';
import type { Platform } from '../../../core/support/platform.js';
import type { ReconnectOptions } from '../../../core/protocol/session/open.js';

import { FakePeerSocket, testPlatform } from './session-peer.js';
import { browserWsBinding } from '../../../core/protocol/session/binding.js';
import { bindingProfileFor } from '../../../session-wire/transcript.js';
import { SessionHandle } from '../../../session-wire/proof.js';
import type { SessionGrant } from '../../../session-wire/session.js';

export { FakePeerSocket, ed25519Sign, buildRotationProofInput, decodeReconnectRequest };

// ── crypto fixture seeds / fixed fields ──────────────────────────────────────

export const SERVER_SEED = hex32(0x41);
export const OLD_SEED = hex32(0x42);
export const serverPub = ed25519PublicKeyFromSeed(SERVER_SEED);
export const oldPub = ed25519PublicKeyFromSeed(OLD_SEED);
export const sessionPub = ed25519PublicKeyFromSeed(hex32(0x43));
export const platform: Platform = testPlatform(new FakePeerSocket());

const HANDLE = SessionHandle.fromBytes(hex32(0x62));
export { HANDLE };
export const INTERNAL_IDENTITY = hex32(0x63);
export const CONNECTION_NONCE = hex32(0x51);
export const GENERATION_NONCE = hex32(0x64);
export const CLIENT_NONCE = hex32(0x11);
export const SERVER_NONCE = hex32(0x21);
export const CHALLENGE_ID = new Uint8Array(16).fill(0x22);
export const CHALLENGE_SIG = sig64(0x7a);
export const EXPORTER = hex32(0x5a);
export const HANDLE_WIRE = HANDLE.toWireString();
export const HANDLE_HEX = Array.from(HANDLE.bytes(), (b) => b.toString(16).padStart(2, '0')).join('');

export function hex32(byte: number): Uint8Array {
  return new Uint8Array(32).fill(byte);
}

export function sig64(byte: number): Uint8Array {
  return new Uint8Array(64).fill(byte);
}

// Legacy push vector for the role-3 round trip (same repo-relative resolution
// as legacy-envelope.test.ts: 5 directories up to the repo root).
export const PUSH_FRAME: Uint8Array = (() => {
  const path = resolve(
    dirname(fileURLToPath(import.meta.url)),
    '../../../../../../..',
    'crates/net/shamir-connect/test-vectors/numeric_session_envelopes.json',
  );
  const rows = JSON.parse(readFileSync(path, 'utf8')) as Array<{ name: string; hex: string }>;
  const row = rows.find((r) => r.name === 'session-envelope-push-ready');
  if (row === undefined) throw new Error('push vector row missing');
  return Uint8Array.from(row.hex.match(/.{2}/g)!.map((b) => Number.parseInt(b, 16)));
})();

export function sampleGrant(overrides: Partial<SessionGrant> = {}): SessionGrant {
  return {
    internalIdentity: INTERNAL_IDENTITY,
    handle: SessionHandle.fromBytes(hex32(0x62)),
    generation: 9n,
    generationNonce: GENERATION_NONCE,
    connectionNonce: CONNECTION_NONCE,
    expiresAtNs: 1_000_000_000_000n,
    serverQueryVersion: 5,
    // Announced range `[1, 5]`: the client negotiates 5 and every scripted
    // open that expects to CONNECT succeeds. A `null` min (the legacy scalar
    // slot) makes the negotiated open refuse with
    // `QueryVersionIncompatibleError` — override `serverQueryVersionMin:
    // null` for tests that specifically exercise an unannounced grant.
    serverQueryVersionMin: 1,
    dictionaries: [
      {
        database: 'default',
        repo: 'main',
        incarnation: new Uint8Array(16).fill(0xab),
        watermark: 1n,
        complete: true,
        entries: [[1n, 'id']],
      },
    ],
    ...overrides,
  };
}

/** Append one byte to force a trailing-bytes rejection. */
export function withTrailing(bytes: Uint8Array): Uint8Array {
  const out = new Uint8Array(bytes.length + 1);
  out.set(bytes, 0);
  out[bytes.length] = 0x01;
  return out;
}

export function expectStrictError(fn: () => unknown): void {
  expect(fn).toThrow(WireStrictError);
}

// ── client cleanup ───────────────────────────────────────────────────────────

type Closable = { close(): Promise<void> };
const openedClients: Closable[] = [];

/** Register a client for afterEach cleanup. */
export function trackClient(client: Closable): void {
  openedClients.push(client);
}

afterEach(async () => {
  while (openedClients.length > 0) {
    await openedClients.pop()!.close().catch(() => undefined);
  }
});

// ── key login scripted peer ──────────────────────────────────────────────────

export const FUTURE_NS = (): bigint => BigInt(Date.now()) * 1_000_000n + 600n * 1_000_000_000n;

/** Recompute the challenge transcript the CLIENT will build (ws-browser profile). */
export function challengeTranscriptFor(
  identityKey: Uint8Array,
  identityVersion: bigint,
  expiresAtNs: bigint,
  hello: {
    username: string;
    kid: string;
    algorithm: number;
    clientNonce: Uint8Array;
    audience: string;
    sessionSigningKey: Uint8Array;
  },
): Uint8Array {
  const helloTranscript = buildKeyLoginHelloTranscript(platform, hello, {
    serverIdentityKey: identityKey,
    serverIdentityVersion: identityVersion,
    connectionNonce: CONNECTION_NONCE,
    canonicalAuthority: 'shamir.test:443',
    origin: 'https://shamir.test',
    binding: bindingProfileFor(browserWsBinding()),
  });
  return buildKeyLoginChallengeTranscript(platform, helloTranscript, SERVER_NONCE, CHALLENGE_ID, expiresAtNs);
}

/** Sign a key-login challenge frame the way the scripted peer would. */
export function scriptedChallenge(
  hello: ReturnType<typeof decodeKeyLoginHello>,
  overrides: {
    expiresAtNs?: bigint;
    challengeSig?: Uint8Array;
    identityVersion?: bigint;
    rotation?: { previousPub: Uint8Array; transitionUntilNs: bigint; rotationProof: Uint8Array };
  } = {},
): Uint8Array {
  const expiresAtNs = overrides.expiresAtNs ?? FUTURE_NS();
  const identityVersion = overrides.identityVersion ?? 7n;
  return encodeKeyLoginChallengeFrame({
    connectionNonce: CONNECTION_NONCE,
    challenge: {
      serverNonce: SERVER_NONCE,
      challengeId: CHALLENGE_ID,
      expiresAtNs,
      serverIdentityKey: serverPub,
      serverIdentityVersion: identityVersion,
      ...(overrides.rotation === undefined ? {} : { challengeRotation: overrides.rotation }),
      challengeSig:
        overrides.challengeSig ??
        ed25519Sign(challengeTranscriptFor(serverPub, identityVersion, expiresAtNs, hello), SERVER_SEED),
    },
  });
}

/** Fake socket that answers the hello with a scripted challenge frame. */
export function keyLoginFixture(
  scriptChallenge: (hello: ReturnType<typeof decodeKeyLoginHello>) => Uint8Array,
): FakePeerSocket {
  const socket = new FakePeerSocket();
  socket.onSend = (body: Uint8Array): void => {
    socket.pushFrame(scriptChallenge(decodeKeyLoginHello(body)));
  };
  return socket;
}

/** Ed25519 credential key handle counting sign() invocations. */
export function credentialSpyKey(seed: Uint8Array): { key: Ed25519KeyHandle; signCalls: () => number } {
  const inner = Ed25519Keypair.fromSeed(seed);
  let calls = 0;
  const key: Ed25519KeyHandle = {
    publicKey: inner.publicKey,
    synchronous: true,
    sign: (message) => {
      calls += 1;
      return inner.sign(message);
    },
  };
  return { key, signCalls: () => calls };
}

/** connectWithKey against a scripted socket; pins the scripted server by default. */
export function connectKey(
  socket: FakePeerSocket,
  credentialKey: Ed25519KeyHandle,
  trustedPin: Uint8Array = platform.sha256(serverPub),
): Promise<ShamirClient> {
  return ShamirClient.connectWithKey(testPlatform(socket), {
    host: 'shamir.test',
    port: 443,
    username: 'alice',
    kid: 'kid-1',
    credentialKey,
    trustedPin,
  });
}

import { ShamirClient } from '../../../core/client/client.js';

// ── reconnect scripted peer ──────────────────────────────────────────────────

export function reconnectFixture(script: {
  challenge: (request: ReturnType<typeof decodeReconnectRequest>) => Uint8Array | undefined;
  onProof?: (body: Uint8Array) => void;
}): FakePeerSocket {
  const socket = new FakePeerSocket();
  socket.onSend = (body: Uint8Array): void => {
    if (socket.bodySent.length === 1) {
      const challenge = script.challenge(decodeReconnectRequest(body));
      if (challenge !== undefined) socket.pushFrame(challenge);
      return;
    }
    script.onProof?.(body);
  };
  return socket;
}

export function reconnectChallenge(
  request: ReturnType<typeof decodeReconnectRequest>,
  overrides: Partial<Parameters<typeof encodeReconnectChallengeFrame>[0]> = {},
): Uint8Array {
  const expiresAtNs = overrides.expiresAtNs ?? FUTURE_NS();
  const challenge = {
    handleDigest: HANDLE.digest(platform),
    generation: 2n,
    generationNonce: GENERATION_NONCE,
    clientNonce: request.clientNonce,
    serverNonce: SERVER_NONCE,
    newConnectionNonce: hex32(0x65),
    audience: request.audience,
    ...(request.origin === undefined ? {} : { origin: request.origin }),
    listenerProfile: request.listenerProfile,
    transportKind: request.transportKind,
    bindingMode: request.bindingMode,
    tlsExporterOrZeros: request.tlsExporterOrZeros,
    serverIdentityKey: serverPub,
    serverIdentityVersion: request.serverIdentityVersion,
    expiresAtNs,
    challengeSig: sig64(0),
    ...overrides,
  };
  challenge.challengeSig = ed25519Sign(buildReconnectChallengeTranscript(challenge), SERVER_SEED);
  return encodeReconnectChallengeFrame(challenge);
}

export function reconnectOpts(extra: Partial<ReconnectOptions> = {}): ReconnectOptions {
  return {
    host: 'shamir.test',
    port: 443,
    handle: HANDLE,
    holder: createMacHolderSigner(platform, hex32(0x51)),
    trustedPin: platform.sha256(serverPub),
    internalIdentity: INTERNAL_IDENTITY,
    ...extra,
  };
}
