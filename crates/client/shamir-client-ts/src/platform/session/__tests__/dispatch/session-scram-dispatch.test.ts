/**
 * Hostile-input tests for the SCRAM handshake dispatch (`runHandshake`,
 * reconcile row 155), via the real integration entry point over a fake WS peer.
 * Seeds are produced by `framing.encode` of the positional wire arrays.
 * Oracle: every mutant ends in a typed Error, never a hang; a fresh valid
 * peer completes the handshake. Note: `core/protocol/__tests__` and
 * `core/protocol/session/__tests__` are at the 7-entry layout limit, so this
 * adjacent dispatch folder is the compliant home for these suites.
 */

import { describe, expect, it } from 'vitest';
import type { Socket, Platform } from '../../../../core/support/platform.js';
import { WsFramer, encode, decode } from '../../../../core/protocol/framing.js';
import { runHandshake } from '../../../../core/protocol/protocol.js';
import {
  BINDING_MODE_TLS_NO_EXPORT,
  TRANSPORT_KIND_WS,
} from '../../../../core/protocol/scram.js';
import { serverChallenge } from '../../../../core/support/__tests__/challenge-fixtures.js';
import * as ed from '@noble/ed25519';
import { sha512 } from '@noble/hashes/sha512';
import {
  assertTyped,
  byteMutants,
  outcome,
  prefixMutants,
  randomMutants,
  withDiagnostics,
} from './harness.js';

if (ed.etc.sha512Sync === undefined) ed.etc.sha512Sync = (...m) => sha512(ed.etc.concatBytes(...m));

class FakeSocket implements Socket {
  sent: Uint8Array[] = [];
  private messageHandler: (data: Uint8Array) => void = () => {};
  private closeHandler: (err?: Error) => void = () => {};
  private pending: Uint8Array[] = [];
  private registered = false;
  private closed = false;
  send(data: Uint8Array): void {
    if (this.closed) throw new Error('connection closed');
    this.sent.push(data);
  }
  onMessage(h: (data: Uint8Array) => void): void {
    this.messageHandler = h;
    this.registered = true;
    const queued = this.pending;
    this.pending = [];
    for (const f of queued) this.messageHandler(f);
  }
  onClose(h: (err?: Error) => void): void {
    this.closeHandler = h;
  }
  close(): Promise<void> {
    this.closed = true;
    this.closeHandler();
    return Promise.resolve();
  }
  /** Producer form of `WsFramer.send`: [u32_be length][body]. */
  pushFrame(body: Uint8Array): void {
    const len = body.length >>> 0;
    const buf = new Uint8Array(4 + body.length);
    buf[0] = (len >>> 24) & 0xff;
    buf[1] = (len >>> 16) & 0xff;
    buf[2] = (len >>> 8) & 0xff;
    buf[3] = len & 0xff;
    buf.set(body, 4);
    if (this.registered) this.messageHandler(buf);
    else this.pending.push(buf);
  }
}

function stubPlatform(): Platform {
  return {
    hmacSha256: () => new Uint8Array(32).fill(9),
    sha256: () => new Uint8Array(32).fill(10),
    randomBytes: (n) => {
      const out = new Uint8Array(n);
      for (let i = 0; i < n; i++) out[i] = (i * 31 + 7) & 0xff;
      return out;
    },
    timingSafeEqual: (a, b) => a.length === b.length,
    argon2id: async () => new Uint8Array(32),
    openSocket: async () => new FakeSocket(),
  };
}

/** Fixed identity seed: the v2 challenge signature over the transcript is real Ed25519. */
const TEST_IDENTITY_SEED = new Uint8Array(32).fill(0x39);
const TEST_IDENTITY_PUB = ed.getPublicKey(TEST_IDENTITY_SEED);
/** `stubPlatform().sha256` output — the key hash the client signs against. */
const STUB_SHA256 = new Uint8Array(32).fill(10);
const CHALLENGE_SALT = new Uint8Array(16).fill(3);
const CHALLENGE_SERVER_NONCE = new Uint8Array(32).fill(4);
const CHALLENGE_KDF = { memoryKb: 19456, time: 2, parallelism: 1, argon2Version: 0x13 };

/** The client nonce `stubPlatform().randomBytes(32)` yields — the seed must match it. */
function stubClientNonce(): Uint8Array {
  const out = new Uint8Array(32);
  for (let i = 0; i < out.length; i++) out[i] = (i * 31 + 7) & 0xff;
  return out;
}

/** `SHAMIR-CHALLENGE-ID-v1` transcript, byte-identical to `scram.ts`. */
function challengeIdentityInput(
  clientNonce: Uint8Array,
  fields: { salt: Uint8Array; serverNonce: Uint8Array; memoryKb: number; time: number; parallelism: number; argon2Version: number },
  pubKeyHash: Uint8Array,
): Uint8Array {
  const u32 = (n: number) => Uint8Array.of(n >>> 24, n >>> 16, n >>> 8, n);
  const chunks: Uint8Array[] = [new TextEncoder().encode('SHAMIR-CHALLENGE-ID-v1'), pubKeyHash, clientNonce,
    fields.serverNonce, fields.salt, u32(fields.memoryKb), u32(fields.time), u32(fields.parallelism),
    Uint8Array.of(fields.argon2Version, TRANSPORT_KIND_WS, BINDING_MODE_TLS_NO_EXPORT), new Uint8Array(32)];
  const input = new Uint8Array(chunks.reduce((sum, part) => sum + part.length, 0));
  let off = 0;
  for (const part of chunks) { input.set(part, off); off += part.length; }
  return input;
}

/** Sign a challenge transcript with the fixture identity (real Ed25519). */
function signEd25519(message: Uint8Array, seed: Uint8Array): Uint8Array {
  const messageCopy: Uint8Array<ArrayBuffer> = Uint8Array.from(message);
  const seedCopy: Uint8Array<ArrayBuffer> = Uint8Array.from(seed);
  return ed.sign(messageCopy, seedCopy);
}

/** Producer seed: the v2 positional Challenge array with a genuine signature. */
function challengeSeed(): Uint8Array {
  const fields = {
    salt: CHALLENGE_SALT,
    serverNonce: CHALLENGE_SERVER_NONCE,
    memoryKb: CHALLENGE_KDF.memoryKb,
    time: CHALLENGE_KDF.time,
    parallelism: CHALLENGE_KDF.parallelism,
    argon2Version: CHALLENGE_KDF.argon2Version,
  };
  const signature = signEd25519(
    challengeIdentityInput(stubClientNonce(), fields, STUB_SHA256),
    TEST_IDENTITY_SEED,
  );
  return encode(serverChallenge(2, {
    ...fields,
    serverPubKey: TEST_IDENTITY_PUB,
    challengeSig: signature,
    challengeRotation: new Uint8Array(0),
  }));
}

function authOkSeed(): Uint8Array {
  // server_signature MUST equal stubPlatform().hmacSha256 output (fill(9))
  // so verifyServerSignature passes and the control genuinely completes.
  return encode([
    new Uint8Array(32).fill(9),
    new Uint8Array(32).fill(6),
    new Uint8Array(64).fill(7),
    new Uint8Array(32).fill(8),
    123n,
  ]);
}


/** Strict narrowing: a decoded SCRAM struct must be a positional array. */
function asArr(v: unknown): unknown[] {
  if (!Array.isArray(v)) throw new Error(`expected positional array, got ${String(v)}`);
  return v;
}

/** Strict narrowing: the element must be wire bytes. */
function bytesAt(arr: unknown[], i: number): Uint8Array {
  const v = arr[i];
  if (!(v instanceof Uint8Array)) throw new Error(`expected bytes at [${i}]`);
  return v;
}

/** Typed byte equality (not JSON, not identity). */
function byteEq(a: Uint8Array, b: Uint8Array): boolean {
  return a.length === b.length && a.every((v, i) => v === b[i]);
}

async function handshakeOutcome(challenge: Uint8Array, final: Uint8Array, label: string) {
  const socket = new FakeSocket();
  const framer = new WsFramer(socket);
  const pending = outcome(
    () => runHandshake(stubPlatform(), framer, 'alice', 'pw'),
    label,
    2000,
  );
  const settled = pending.then(() => true, () => true);
  // The FakeSocket delivers pushed frames synchronously and the stub platform's
  // async steps resolve in microtasks, so every client `send` is reachable by
  // draining microtasks; the setImmediate fallback covers a macrotask hop. The
  // former `setTimeout(1)` ticks put every sweep case on the vitest timer heap,
  // whose latency under parallel load dominated the sweep runtime. Exit
  // conditions (sent counts, settled race, 100-iteration bound) are unchanged.
  let microRounds = 0;
  const tick = (): Promise<boolean> =>
    ++microRounds <= 8
      ? Promise.resolve(false)
      : new Promise((r) => setImmediate(() => r(false)));
  for (let t = 0; socket.sent.length < 1 && t < 100; t++) {
    if (await Promise.race([settled, tick()])) break;
  }
  socket.pushFrame(challenge);
  microRounds = 0;
  for (let t = 0; socket.sent.length < 2 && t < 100; t++) {
    if (await Promise.race([settled, tick()])) break;
  }
  socket.pushFrame(final);
  const o = await pending;
  await framer.close();
  return o;
}

/** Number of tests each CPU-bound mutant sweep is split into. */
const SWEEP_PARTS = 6;

describe('SCRAM handshake dispatch under hostile peer frames', () => {
  it('control: fresh fake peer with valid challenge and auth_ok completes', async () => {
    const o = await handshakeOutcome(challengeSeed(), authOkSeed(), 'control');
    if (o.kind !== 'resolved') {
      throw new Error(`control did not resolve: ${o.kind}`);
    }
    const r = o.value as { sessionId: Uint8Array; identitySig: Uint8Array; serverQueryVersion: number };
    expect(r.sessionId).toHaveLength(32);
    expect(r.identitySig).toHaveLength(64);
    expect(r.serverQueryVersion).toBe(0);
  });

  it('the error-map response frame rejects with the typed authentication Error', async () => {
    const o = await handshakeOutcome(challengeSeed(), encode({ error: 'denied' }), 'error-map');
    expect(o.kind).toBe('rejected');
    assertTyped('error-map', encode({ error: 'denied' }), (o as { error: unknown }).error);
    expect(((o as { error: Error }).error).message).toContain('authentication failed');
  });

  // Each sweep is split into SWEEP_PARTS tests over disjoint slices of the SAME
  // mutant list (index modulo), so one test never holds the whole CPU-bound
  // sweep inside a single timeout budget; the summary test below pins that the
  // slices together cover every mutant.
  const authOkSweep = { cases: 0, accepted: 0 };
  for (let part = 0; part < SWEEP_PARTS; part++) {
    it(`every single-byte replacement of the auth_ok frame rejects typed (part ${part + 1}/${SWEEP_PARTS})`, async () => {
      const authOk = authOkSeed();
      // The challenge seed is deterministic (fixed identity, stub nonce), so
      // it is built once — a fresh per-case Ed25519 signing would dominate the
      // sweep runtime without changing a single input byte.
      const challenge = challengeSeed();
      const mutants = byteMutants(authOk).filter((_, i) => i % SWEEP_PARTS === part);
      let cases = 0;
      for (const m of mutants) {
        const o = await handshakeOutcome(challenge, m.bytes, m.name);
        withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
          if (o.kind === 'rejected') {
            assertTyped(m.name, m.bytes, o.error, m.offset, m.byte);
          } else if (o.kind === 'resolved') {
            authOkSweep.accepted++;
            const mut = asArr(decode(m.bytes));
            expect(decode(encode(mut))).toEqual(mut);
            expect(byteEq(m.bytes, authOk)).toBe(false);
            // The session the caller receives must be exactly the mutated
            // wire session id, not just any 32 bytes.
            expect(byteEq((o.value as { sessionId: Uint8Array }).sessionId, bytesAt(mut, 3))).toBe(true);
          } else {
            throw new Error(`HANG ${m.name}`);
          }
        });
        cases++;
      }
      expect(cases).toBe(mutants.length);
      authOkSweep.cases += cases;
    });
  }

  it('the auth_ok sweep parts cover every mutant and at least one mutant resolved', () => {
    expect(authOkSweep.cases).toBe(byteMutants(authOkSeed()).length);
    expect(authOkSweep.accepted).toBeGreaterThan(0);
  });

  const challengeSweep = { cases: 0 };
  for (let part = 0; part < SWEEP_PARTS; part++) {
    it(`every single-byte replacement of the signed challenge frame rejects typed (part ${part + 1}/${SWEEP_PARTS})`, async () => {
      const challenge = challengeSeed();
      const authOk = authOkSeed();
      const mutants = byteMutants(challenge).filter((_, i) => i % SWEEP_PARTS === part);
      let cases = 0;
      for (const m of mutants) {
        const o = await handshakeOutcome(m.bytes, authOk, m.name);
        withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
          // Every challenge byte is authenticated by the v2 identity signature
          // (or gated by the exact-marker layout), so no mutation may pass.
          expect(o.kind).toBe('rejected');
          assertTyped(m.name, m.bytes, (o as { error: unknown }).error, m.offset, m.byte);
        });
        cases++;
      }
      expect(cases).toBe(mutants.length);
      challengeSweep.cases += cases;
    });
  }

  it('the challenge sweep parts cover every mutant', () => {
    expect(challengeSweep.cases).toBe(byteMutants(challengeSeed()).length);
  });

  const prefixSweep = { cases: 0 };
  for (let part = 0; part < SWEEP_PARTS; part++) {
    it(`prefixes of the challenge and auth_ok frames reject typed (part ${part + 1}/${SWEEP_PARTS})`, async () => {
      // Seeds are computed ONCE and compared by role, never by object identity:
      // fresh seed calls return new Uint8Arrays, so identity comparisons would
      // silently leave the control inputs unchanged in both frames.
      const challengeSeedBytes = challengeSeed();
      const authOkSeedBytes = authOkSeed();
      let cases = 0;
      for (const [which, seed] of [
        ['challenge', challengeSeedBytes],
        ['auth_ok', authOkSeedBytes],
      ] as const) {
        for (const m of prefixMutants(seed).filter((_, i) => i % SWEEP_PARTS === part)) {
          const challenge = which === 'challenge' ? m.bytes : challengeSeedBytes;
          const final = which === 'auth_ok' ? m.bytes : authOkSeedBytes;
          const o = await handshakeOutcome(challenge, final, m.name);
          withDiagnostics(m.name, m.bytes, m.offset, undefined, () => {
            expect(o.kind).toBe('rejected');
            assertTyped(m.name, m.bytes, (o as { error: unknown }).error, m.offset);
          });
          cases++;
        }
      }
      prefixSweep.cases += cases;
    });
  }

  it('the prefix sweep parts cover every prefix of both frames', () => {
    expect(prefixSweep.cases).toBe(challengeSeed().length + authOkSeed().length);
  });

  it('random challenge and auth_ok frames end typed (refusal or a valid differing session)', async () => {
    // Seeds computed once; the mutated frame is selected by role, so the
    // non-mutated control input is genuinely the OTHER frame and the mutant
    // is genuinely delivered.
    const challengeSeedBytes = challengeSeed();
    const authOkSeedBytes = authOkSeed();
    const authOkSessionId = bytesAt(asArr(decode(authOkSeedBytes)), 3);
    let cases = 0;
    for (const [which, seed] of [
      ['challenge', challengeSeedBytes],
      ['auth_ok', authOkSeedBytes],
    ] as const) {
      for (const m of randomMutants(seed, 32, 0x2c9f1b)) {
        const challenge = which === 'challenge' ? m.bytes : challengeSeedBytes;
        const final = which === 'auth_ok' ? m.bytes : authOkSeedBytes;
        const o = await handshakeOutcome(challenge, final, m.name);
        withDiagnostics(m.name, m.bytes, m.offset, undefined, () => {
          if (o.kind === 'rejected') {
            assertTyped(m.name, m.bytes, (o as { error: unknown }).error, m.offset);
          } else if (o.kind === 'resolved') {
            expect(byteEq((o.value as { sessionId: Uint8Array }).sessionId, authOkSessionId)).toBe(true);
          } else {
            throw new Error(`HANG ${m.name}`);
          }
        });
        cases++;
      }
    }
    expect(cases).toBe(64);
  });

  /**
   * A challenge frame whose body is msgpack nil must reject typed — never
   * the untyped TypeError of reading `chArr[CH_SALT]` on null outside the
   * typed length/value validation path.
   */
  async function scram_null_challenge_rejects_typed(): Promise<void> {
    const frame = encode(null);
    const o = await handshakeOutcome(frame, authOkSeed(), 'scram_null_challenge');
    expect(o.kind).toBe('rejected');
    const error = (o as { error: unknown }).error;
    expect(error instanceof RangeError || error instanceof TypeError).toBe(false);
  }

  /**
   * A nil auth_ok frame must yield the typed non-array refusal — never the
   * untyped TypeError of reading `.error` on null.
   */
  async function scram_null_auth_ok_rejects_typed(): Promise<void> {
    const frame = encode(null);
    const o = await handshakeOutcome(challengeSeed(), frame, 'scram_null_auth_ok');
    expect(o.kind).toBe('rejected');
    const error = (o as { error: unknown }).error;
    expect(error instanceof RangeError || error instanceof TypeError).toBe(false);
  }

  it('nil challenge frame rejects typed', async () => {
    await scram_null_challenge_rejects_typed();
  });

  it('nil auth_ok frame rejects typed', async () => {
    await scram_null_auth_ok_rejects_typed();
  });
});
