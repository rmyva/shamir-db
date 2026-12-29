/**
 * Unit tests for `ShamirClient.connectLocal` — the local-IPC (Unix domain
 * socket / Windows Named Pipe, spec TRANSPORT_UNIX.md) connect path.
 *
 * No live server, no real `net.Socket` — drives a real
 * `ShamirClient.connectLocal` against a `FakePlatform` whose
 * `openIpcSocket` resolves to a `FakeSocket` with real SHA-256 / Ed25519
 * crypto. The scripted peer completes the SCRAM handshake AND the mandatory
 * activation exchange (challenge → confirm → grant), then answers one
 * authenticated proof request frame so the test can pin its wire fields.
 */

import { describe, it, expect, afterEach, vi } from 'vitest';
import type { Socket, Platform, Argon2Params } from '../../support/platform.js';
import { encode, decode } from '../../protocol/framing.js';
import { serverChallenge } from '../../support/__tests__/challenge-fixtures.js';
import { ShamirClient } from '../client.js';
import type { ConnectLocalOptions } from '../../types/index.js';
import { ARGON2_VERSION_13, TRANSPORT_KIND_UNIX, BINDING_MODE_NONE, SUPPORTED_VERSION } from '../../protocol/scram.js';
import { buildAuthMessage } from '../../protocol/scram.js';
import {
  decodeActivationConfirmFrame,
  encodeActivationChallengeFrame,
  encodeActivationGrantFrame,
} from '../../../session-wire/activation.js';
import {
  decodeProofRequestFrame,
  SessionHandle,
} from '../../../session-wire/proof.js';
import { encodeSessionResponseFrame } from '../../../session-wire/session.js';
import { decodeDbRequest } from '../../support/wire-dict/root/request.js';
import { encodeDbResponse } from '../../support/wire-dict/root/response.js';
import { waitFor, openFakeSessionClient, type FakeClientSession } from '../../../__tests__/connection/session-wire/session-peer.js';
import { openIpcSocket } from '../../../platform/node.js';
import * as ed from '@noble/ed25519';
import { sha512 } from '@noble/hashes/sha512';
import { sha256 } from '@noble/hashes/sha256';
import { buildIdentityInput } from '../../protocol/session/open.js';

if (ed.etc.sha512Sync === undefined) {
  ed.etc.sha512Sync = (...m) => sha512(ed.etc.concatBytes(...m));
}

const SERVER_PRIV = new Uint8Array(32).fill(7);
const SERVER_PUB = ed.getPublicKey(SERVER_PRIV);

const openedClients: ShamirClient[] = [];

describe('openIpcSocket endpoint validation', () => {
  it('rejects invalid platform addresses before attempting I/O', async () => {
    const addresses = process.platform === 'win32'
      ? ['shamir-db', '\\\\.\\pipe\\nested\\component', '\\\\.\\pipe\\bad\0name']
      : ['relative.sock', '/tmp/with\0nul'];
    for (const address of addresses) {
      await expect(openIpcSocket(address)).rejects.toThrow('Invalid IPC endpoint');
    }
  });
});


afterEach(async () => {
  vi.useRealTimers();
  while (openedClients.length > 0) {
    const c = openedClients.pop()!;
    try {
      await c.close();
    } catch {
      /* socket may already be closed */
    }
  }
});

// ─── FakeSocket (deferred delivery — mirrors client.test.ts) ───────────────

class FakeSocket implements Socket {
  sent: Uint8Array[] = [];
  /** Scripted-peer hook, called after recording each send. */
  onSend: (body: Uint8Array) => void = () => undefined;
  private messageHandler: (_data: Uint8Array) => void = () => {};
  closeHandler: (_err?: Error) => void = () => {};
  private pending: Uint8Array[] = [];
  private _handlerRegistered = false;
  private _closed = false;

  send(data: Uint8Array): void {
    if (this._closed) throw new Error('connection closed');
    this.sent.push(data);
    const body = data.slice(4);
    this.onSend(body);
  }
  onMessage(h: (data: Uint8Array) => void): void {
    this.messageHandler = h;
    this._handlerRegistered = true;
    const queued = this.pending;
    this.pending = [];
    for (const f of queued) this.messageHandler(f);
  }
  onClose(h: (err?: Error) => void): void {
    this.closeHandler = h;
  }
  close(): Promise<void> {
    this._closed = true;
    this.closeHandler();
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
    if (this._handlerRegistered) {
      this.messageHandler(buf);
    } else {
      this.pending.push(buf);
    }
  }
}

// ─── deterministic fake crypto (mirrors protocol.test.ts) ──────────────────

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
  const cat2 = new Uint8Array(cat.length + 1);
  cat2.set(cat, 0);
  cat2.set(new Uint8Array([0x5a]), cat.length);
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
  const tag = new Uint8Array([p.memoryKb & 0xff, p.time & 0xff, p.parallelism & 0xff]);
  const cat = new Uint8Array(password.length + salt.length + tag.length);
  cat.set(password, 0);
  cat.set(salt, password.length);
  cat.set(tag, password.length + salt.length);
  return fakeHmac(new TextEncoder().encode('argon2'), cat);
}

const SALT = new Uint8Array(16).fill(0xa5);
const SERVER_NONCE = new Uint8Array(32).fill(0x5a);
const KDF = { memoryKb: 65536, time: 3, parallelism: 1, argon2Version: ARGON2_VERSION_13 };
const USERNAME = 'admin';
const PASSWORD = 'correct horse battery staple';

function challengeFrame(clientNonce: Uint8Array): Uint8Array {
  const u32be = (n: number): Uint8Array => Uint8Array.of(
    (n >>> 24) & 0xff,
    (n >>> 16) & 0xff,
    (n >>> 8) & 0xff,
    n & 0xff,
  );
  // Independently construct the v2 challenge-signature input required by
  // runHandshake; IPC uses UNIX/none binding and an all-zero exporter.
  const challengeInput = [
    new TextEncoder().encode('SHAMIR-CHALLENGE-ID-v1'),
    sha256(SERVER_PUB),
    clientNonce,
    SERVER_NONCE,
    SALT,
    u32be(KDF.memoryKb),
    u32be(KDF.time),
    u32be(KDF.parallelism),
    Uint8Array.of(KDF.argon2Version),
    Uint8Array.of(0x03, 0x00),
    new Uint8Array(32),
  ];
  const input = new Uint8Array(challengeInput.reduce((length, part) => length + part.length, 0));
  let offset = 0;
  for (const part of challengeInput) {
    input.set(part, offset);
    offset += part.length;
  }
  return encode(serverChallenge(2, {
    salt: SALT,
    memoryKb: KDF.memoryKb,
    time: KDF.time,
    parallelism: KDF.parallelism,
    serverNonce: SERVER_NONCE,
    serverPubKey: SERVER_PUB,
    challengeSig: ed.sign(input, SERVER_PRIV),
  }));
}

/** Builds a fake `Platform` whose `openIpcSocket` resolves to `socket`. */
function makeFakePlatform(socket: FakeSocket): Platform {
  return {
    hmacSha256: (k, d) => fakeHmac(k, d),
    // REAL SHA-256: auth_ok.identity_sig is Ed25519 over an input that
    // hashes the server pub key — a stand-in digest would make the fixture
    // signature unverifiable by the client's recomputation.
    sha256: (d) => sha256(d),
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
      throw new Error('not used by connectLocal');
    },
    openIpcSocket: async () => socket,
  };
}

function computeServerSignature(platform: Platform, clientNonce: Uint8Array): Uint8Array {
  const authMessage = buildAuthMessage(USERNAME.normalize('NFC'), clientNonce, {
    serverNonce: SERVER_NONCE,
    salt: SALT,
    kdf: KDF,
    transportKind: TRANSPORT_KIND_UNIX,
    bindingMode: BINDING_MODE_NONE,
    supportedVersion: 2,
  });
  const syncArgon = platform.argon2id as unknown as (
    pw: Uint8Array,
    s: Uint8Array,
    p: Argon2Params,
  ) => Uint8Array;
  const salted = syncArgon(new TextEncoder().encode(PASSWORD), SALT, KDF);
  const serverKey = platform.hmacSha256(salted, new TextEncoder().encode('Server Key'));
  return platform.hmacSha256(serverKey, authMessage);
}

// ─── keepalive timing (real channel, fake timers) ──────────────────────────

/** Quiet period used by the keepalive tests below. */
const PERIOD = 1_000;

/**
 * A live session over the fake peer; every ping frame that leaves is
 * timestamped and answered with a pong. The send timestamps come from the
 * peer side, so they observe the real `RequestChannel` send (its
 * `lastSendAt` anchor is set only after a successful `framer.send`) — no
 * test ever touches the channel's clock by hand.
 */
async function keepaliveSession(): Promise<{ s: FakeClientSession; sends: number[] }> {
  const s = await openFakeSessionClient({ requestTimeoutMs: 0 });
  openedClients.push(s.client);
  keepaliveSessions.push(s);
  const sends: number[] = [];
  // The handshake is already over: every later frame is a ping request.
  s.socket.onSend = (body: Uint8Array): void => {
    sends.push(performance.now());
    const frame = decodeProofRequestFrame(body);
    expect(decodeDbRequest(frame.envelope.body)['op']).toBe('ping');
    s.socket.pushFrame(encodeSessionResponseFrame({
      requestId: frame.envelope.requestId,
      res: encodeDbResponse({ kind: 'pong' }),
    }));
  };
  return { s, sends };
}

/** Keepalive sessions, torn down by the describe's own `afterEach` below. */
const keepaliveSessions: FakeClientSession[] = [];

/** One real request over the channel: moves the send anchor for the keepalive. */
async function traffic(s: FakeClientSession): Promise<void> {
  await s.client.ping();
}

describe('ShamirClient keepalive timing (fake timers, real channel)', () => {
  // The schedule's timer must go while the fake clock still owns it; real
  // timers come back only afterwards (the file's `afterEach` closes up).
  afterEach(() => {
    for (const s of keepaliveSessions) s.client.setKeepalive(null);
    vi.useRealTimers();
  });

  /** Kill the default keepalive, switch clocks, re-anchor, arm the schedule. */
  async function armed(): Promise<{ s: FakeClientSession; sends: number[] }> {
    const { s, sends } = await keepaliveSession();
    s.client.setKeepalive(null); // the constructor's default: no real timer leaks
    // The schedule reads the monotonic clock: it has to be faked as well.
    vi.useFakeTimers({
      toFake: ['setTimeout', 'clearTimeout', 'setInterval', 'clearInterval', 'Date', 'performance'],
    });
    // Real traffic first: the channel anchor was set with the real clock at
    // dial time; this send re-anchors it on the fake clock.
    await traffic(s);
    s.client.setKeepalive(PERIOD);
    return { s, sends };
  }

  it('a mid-period send defers the ping exactly one full quiet period', async () => {
    const { s, sends } = await armed();
    const t0 = sends[0]!;

    // Traffic at t=500, mid-period.
    await vi.advanceTimersByTimeAsync(500);
    await traffic(s);

    // t=1499: only 999 ms of silence since the send — nothing yet.
    await vi.advanceTimersByTimeAsync(999);
    expect(sends).toEqual([t0, t0 + 500]);

    // t=1500: exactly one full quiet period after the send — one keepalive ping.
    await vi.advanceTimersByTimeAsync(1);
    expect(sends).toEqual([t0, t0 + 500, t0 + 1_500]);
  });

  it('traffic at t=600 pings at t=1600: one quiet period after the send', async () => {
    const { s, sends } = await armed();
    const t0 = sends[0]!;

    await vi.advanceTimersByTimeAsync(600);
    await traffic(s);

    await vi.advanceTimersByTimeAsync(999); // t=1599
    expect(sends).toEqual([t0, t0 + 600]);

    await vi.advanceTimersByTimeAsync(1); // t=1600
    expect(sends).toEqual([t0, t0 + 600, t0 + 1_600]);
  });

  it('re-applying the period in force does not restart the schedule', async () => {
    const { s, sends } = await armed();
    const t0 = sends[0]!;
    // Advance 600 ms, then re-apply the same period twice: the schedule must
    // keep its phase, so the ping stays at t=1000, not 1600.
    await vi.advanceTimersByTimeAsync(600);
    s.client.setKeepalive(PERIOD);
    s.client.setKeepalive(PERIOD);
    await vi.advanceTimersByTimeAsync(399); // t=999
    expect(sends).toEqual([t0]);
    await vi.advanceTimersByTimeAsync(1); // t=1000
    expect(sends).toEqual([t0, t0 + 1_000]);
  });
});

// ─── tests ──────────────────────────────────────────────────────────────────

describe('ShamirClient.connectLocal', () => {
  const opts: ConnectLocalOptions = {
    addr: '/run/shamir/shamir-db.sock',
    username: USERNAME,
    password: PASSWORD,
    // The subject is the IPC flow, not the server pin.
    acceptNewHost: true,
  };

  it('throws immediately when the Platform has no openIpcSocket (e.g. BrowserPlatform)', async () => {
    const platformWithoutIpc: Platform = {
      hmacSha256: (k, d) => fakeHmac(k, d),
      sha256: (d) => fakeHmac(new Uint8Array(0), d),
      randomBytes: (n) => new Uint8Array(n),
      timingSafeEqual: (a, b) => a.length === b.length,
      argon2id: async () => new Uint8Array(32),
      openSocket: async () => {
        throw new Error('not used');
      },
      // openIpcSocket intentionally omitted.
    };

    await expect(ShamirClient.connectLocal(platformWithoutIpc, opts)).rejects.toThrow(
      /does not implement openIpcSocket/,
    );
  });

  it('happy path: authenticates over the fake IPC socket and returns a ready client', async () => {
    const socket = new FakeSocket();
    const platform = makeFakePlatform(socket);

    const clientNonce = platform.randomBytes(32);
    const serverSig = computeServerSignature(platform, clientNonce);
    const sessionId = new Uint8Array(32).fill(0x11);
    // A real server grants a family identity that differs from the auth_ok id.
    const familyIdentity = new Uint8Array(32).fill(0x12);
    const serverPubKey = SERVER_PUB;
    const expiresAtNs = BigInt('1830000000000000000');
    // Real Ed25519 identity_sig over the identity input the client
    // recomputes in verifyAuthOkIdentity (same auth_message bytes: IPC
    // binding = TRANSPORT_KIND_UNIX/BINDING_MODE_NONE, zero exporter, the
    // deterministic client_nonce). An all-zero sig fails the now-mandatory
    // verification, so the fixture must sign for real.
    const identitySig = ed.sign(
      buildIdentityInput(platform, {
        serverPubKey,
        transportKind: TRANSPORT_KIND_UNIX,
        bindingMode: BINDING_MODE_NONE,
        tlsExporterOrZeros: new Uint8Array(32),
        authMessage: buildAuthMessage(USERNAME.normalize('NFC'), clientNonce, {
          serverNonce: SERVER_NONCE,
          salt: SALT,
          kdf: KDF,
          transportKind: TRANSPORT_KIND_UNIX,
          bindingMode: BINDING_MODE_NONE,
          supportedVersion: 2,
        }),
        sessionId,
        expiresAtNs,
      }),
      SERVER_PRIV,
    );

    socket.pushFrame(challengeFrame(clientNonce));
    socket.pushFrame(
      encode([
        serverSig,
        serverPubKey,
        identitySig,
        sessionId,
        expiresAtNs,
        // The HINTED 11-member AuthOk form (protocol.ts
        // OK_DICTIONARIES_HINTED = 10): resumption_ticket?,
        // resumption_expires_at_ns?, server_query_version,
        // rotation_in_progress?, kdf_upgrade_required?, dictionaries.
        null,
        null,
        2,
        null,
        false,
        [],
      ]),
    );

    // ── mandatory activation exchange ────────────────────────────────────
    const ACTIVATION_CHALLENGE = new Uint8Array(32).fill(0x77);
    const HANDLE_BYTES = new Uint8Array(32).fill(0x22);
    const GENERATION_NONCE = new Uint8Array(32).fill(0x33);
    const CONNECTION_NONCE = new Uint8Array(32).fill(0x44);
    const grantHandle = SessionHandle.fromBytes(HANDLE_BYTES);
    // The grant (re)delivers the per-repo dictionary snapshot the session
    // cache is filled from (auth_ok no longer feeds the request session).
    const grantDictionaries = [{
      database: 'app_db',
      repo: 'main',
      incarnation: new Uint8Array([
        0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07,
        0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
      ]),
      watermark: 2n,
      complete: true,
      entries: [[1n, 'alpha'], [2n, 'beta']] as [bigint, string][],
    }];
    socket.pushFrame(encodeActivationChallengeFrame({
      challenge: {
        challenge: ACTIVATION_CHALLENGE,
        expiresAtNs: BigInt(Date.now()) * 1_000_000n + 3600n * 1_000_000_000n,
      },
      sessionIdentity: sessionId,
    }));
    let confirmSeen: unknown = undefined;
    socket.onSend = (body: Uint8Array): void => {
      // The only client frame after auth_ok is the activation confirm; the
      // peer answers it with the signed-equivalent session grant. Requests
      // (proof frames) arrive later and are inspected directly.
      let confirm;
      try {
        confirm = decodeActivationConfirmFrame(body);
      } catch {
        return; // not a confirm frame (e.g. a proof request) — ignore
      }
      // Pin the confirm's echoed challenge and 32-byte MAC shape.
      expect(confirm.challenge).toEqual(ACTIVATION_CHALLENGE);
      expect(confirm.mac).toHaveLength(32);
      confirmSeen = confirm;
      // The next client frame after the grant will be a proof request.
      socket.onSend = (): void => undefined;
      socket.pushFrame(encodeActivationGrantFrame({
        session: {
          internalIdentity: familyIdentity,
          handle: grantHandle,
          generation: 0n,
          generationNonce: GENERATION_NONCE,
          connectionNonce: CONNECTION_NONCE,
          expiresAtNs: BigInt(Date.now()) * 1_000_000n + 3600n * 1_000_000_000n,
          serverQueryVersion: 6,
          serverQueryVersionMin: 2,
          dictionaries: grantDictionaries,
        },
      }));
    };

    const client = await ShamirClient.connectLocal(platform, opts);
    openedClients.push(client);

    // The confirm frame was really produced and echoed the fixture challenge.
    expect(confirmSeen).toBeDefined();

    expect(client.sessionId()).toEqual(familyIdentity);
    expect(client.serverPubKeyPin()).toEqual(sha256(serverPubKey));
    // Internal identity (activation) vs opaque session handle distinction.
    expect(client.sessionHandle().bytes()).toEqual(HANDLE_BYTES);
    expect(client.sessionHandle().bytes()).not.toEqual(familyIdentity);
    expect(client.generation()).toBe(0n);
    // [2,6] ∩ [5,5] → the highest common major.
    expect(client.serverQueryVersion()).toBe(5);

    // FK1-D §4: the GRANT-delivered snapshot fills the session's dictionary
    // cache (name ↔ id both directions, exact Inc) — the numeric insert path
    // can lower 'alpha'/'beta' and auto-attach ['main', Inc].
    expect(client.dictionaries.incarnationOf('app_db', 'main')).toEqual(
      new Uint8Array([
        0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07,
        0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
      ]),
    );
    expect(client.dictionaries.isComplete('app_db', 'main')).toBe(true);
    const map = client.dictionaries.fieldMap('app_db', 'main');
    expect(map?.getId('alpha')).toBe(1n);
    expect(map?.getId('beta')).toBe(2n);
    expect(map?.getName(2n)).toBe('beta');

    // The auth_init frame sent over the fake socket must be the POSITIONAL
    // 4-array `[user, client_nonce, binding_mode, version]`, with
    // binding_mode = BINDING_MODE_NONE (0), not the WS default.
    expect(socket.sent.length).toBeGreaterThanOrEqual(3);
    const initDecoded = decode(socket.sent[0].subarray(4)) as unknown[];
    expect(Array.isArray(initDecoded)).toBe(true);
    expect(initDecoded).toHaveLength(4);
    expect(initDecoded[0]).toBe(USERNAME.normalize('NFC'));
    expect(initDecoded[1] as Uint8Array).toHaveLength(32);
    expect(initDecoded[2]).toBe(BINDING_MODE_NONE);
    expect(initDecoded[3]).toBe(SUPPORTED_VERSION);

    // ── the first client request arrives as an authenticated proof frame ──
    // Send order: auth_init, client proof, activation confirm, request.
    const pending = client.ping();
    await waitFor(() => socket.sent.length >= 4, 30_000, 'proof request frame');
    const proof = decodeProofRequestFrame(socket.sent[3].subarray(4));
    expect(proof.envelope.handleDigest).toEqual(grantHandle.digest(platform));
    expect(proof.envelope.generation).toBe(0n);
    expect(proof.envelope.connectionNonce).toEqual(CONNECTION_NONCE);
    expect(proof.envelope.generationNonce).toEqual(GENERATION_NONCE);
    expect(proof.envelope.sequence).toBe(0n);
    expect(proof.envelope.requestId).toBe(1);
    expect(decodeDbRequest(proof.envelope.body)['op']).toBe('ping');
    socket.pushFrame(encodeSessionResponseFrame({
      requestId: proof.envelope.requestId,
      res: encodeDbResponse({ kind: 'pong' }),
    }));
    await expect(pending).resolves.toEqual({ kind: 'pong' });
  });
});
