/**
 * Unit tests for the tls_exporter channel binding and its effect on the
 * handshake (`auth_init` binding_mode and the exporter inside auth_message).
 * Fakes only: no network.
 */

import { describe, it, expect, vi } from 'vitest';
import { createHash, createHmac } from 'node:crypto';
import type { Socket, Platform, Argon2Params } from '../../../support/platform.js';
import { WsFramer, decode, encode } from '../../framing.js';
import { runHandshake } from '../../protocol.js';
import { serverChallenge } from '../../../support/__tests__/challenge-fixtures.js';
import * as ed from '@noble/ed25519';
import { sha512 } from '@noble/hashes/sha512';
import { sha256 } from '@noble/hashes/sha256';
import {
  TRANSPORT_KIND_TCP,
  TRANSPORT_KIND_WS,
  BINDING_MODE_TLS_EXPORTER,
  buildAuthMessage,
  computeClientProof,
} from '../../scram.js';
import type { KdfParams } from '../../scram.js';
import type { ChannelBinding } from '../binding.js';
import { browserWsBinding, tlsExporterBinding } from '../binding.js';
import { buildIdentityInput } from '../open.js';

if (ed.etc.sha512Sync === undefined) ed.etc.sha512Sync = (...m) => sha512(ed.etc.concatBytes(...m));
const TEST_SEED = new Uint8Array(32).fill(0x51);
const TEST_PUB = ed.getPublicKey(TEST_SEED);
function signEd25519(message: Uint8Array, seed: Uint8Array) {
  const messageForSigning: Uint8Array<ArrayBuffer> = Uint8Array.from(message);
  const seedForSigning: Uint8Array<ArrayBuffer> = Uint8Array.from(seed);
  return ed.sign(messageForSigning, seedForSigning);
}
function challengeV2(clientNonce: Uint8Array, exporter: Uint8Array, transportKind: number, bindingMode: number, fields: { salt: Uint8Array; memoryKb: number; time: number; parallelism: number; argon2Version: number; serverNonce: Uint8Array }) {
  const u32 = (n: number) => Uint8Array.of(n >>> 24, n >>> 16, n >>> 8, n);
  const parts: Uint8Array[] = [new TextEncoder().encode('SHAMIR-CHALLENGE-ID-v1'), sha256(TEST_PUB), clientNonce, fields.serverNonce, fields.salt, u32(fields.memoryKb), u32(fields.time), u32(fields.parallelism), Uint8Array.of(fields.argon2Version, transportKind, bindingMode), exporter];
  const input = new Uint8Array(parts.reduce((s, p) => s + p.length, 0)); let off = 0; for (const p of parts) { input.set(p, off); off += p.length; }
  return serverChallenge(2, { ...fields, serverPubKey: TEST_PUB, challengeSig: signEd25519(input, TEST_SEED), challengeRotation: new Uint8Array(0) });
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

  simulateClose(err?: Error): void {
    this._closed = true;
    this.closeHandler(err);
  }
}

function frame(value: unknown): Uint8Array {
  const payload = encode(value);
  const out = new Uint8Array(4 + payload.length);
  new DataView(out.buffer).setUint32(0, payload.length, false);
  out.set(payload, 4);
  return out;
}

const USER = 'alice';
const PASSWORD = 'pw';
const CLIENT_NONCE = new Uint8Array(32).fill(0x11);
const SERVER_NONCE = new Uint8Array(32).fill(0x22);
const SALT = new Uint8Array(16).fill(0x33);
const KDF: KdfParams = {
  memoryKb: 19456,
  time: 2,
  parallelism: 1,
  argon2Version: 19,
};

const platform = {
  randomBytes: (n: number) => new Uint8Array(n).fill(0x11),
  hmacSha256: (key: Uint8Array, data: Uint8Array) =>
    new Uint8Array(createHmac('sha256', key).update(data).digest()),
  sha256: (data: Uint8Array) =>
    new Uint8Array(createHash('sha256').update(data).digest()),
  argon2id: async (password: Uint8Array, salt: Uint8Array, _params: Argon2Params) =>
    new Uint8Array(createHash('sha256').update(password).update(salt).digest()),
  timingSafeEqual: (a: Uint8Array, b: Uint8Array) =>
    a.length === b.length && a.every((v, i) => v === b[i]),
} as unknown as Platform;

describe('tlsExporterBinding', () => {
  it('builds the tls_exporter profile for TCP and WS', () => {
    const e = new Uint8Array(32).fill(9);
    const tcp = tlsExporterBinding(0x01, e);
    expect(tcp.transportKind).toBe(TRANSPORT_KIND_TCP);
    expect(tcp.bindingMode).toBe(0x01);
    expect(tcp.bindingMode).toBe(BINDING_MODE_TLS_EXPORTER);
    expect(tcp.exporter).toEqual(e);

    const ws = tlsExporterBinding(0x02, e);
    expect(ws.transportKind).toBe(TRANSPORT_KIND_WS);
    expect(ws.bindingMode).toBe(BINDING_MODE_TLS_EXPORTER);
    expect(ws.exporter).toEqual(e);
  });

  it('returns a copy of the exporter', () => {
    const e = new Uint8Array(32).fill(9);
    const a = tlsExporterBinding(0x01, e);
    const b = tlsExporterBinding(0x01, e);
    expect(a.exporter).not.toBe(b.exporter);
    expect(a.exporter).not.toBe(e);

    e[0] = 0xff;
    expect(a.exporter[0]).toBe(9);

    a.exporter[1] = 0xee;
    expect(e[1]).toBe(9);
    expect(b.exporter[1]).toBe(9);
  });

  it('rejects exporters that are not 32 bytes', () => {
    expect(() => tlsExporterBinding(0x01, new Uint8Array(31))).toThrow(RangeError);
    expect(() => tlsExporterBinding(0x01, new Uint8Array(33))).toThrow(
      'TLS exporter must be 32 bytes',
    );
  });
});

describe('runHandshake with the tls_exporter binding', () => {
  it('sends binding_mode 0x01 in auth_init', async () => {
    const socket = new FakeSocket();
    const framer = new WsFramer(socket);
    const handshake = runHandshake(
      platform,
      framer,
      USER,
      PASSWORD,
      tlsExporterBinding(0x01, new Uint8Array(32).fill(9)),
    );
    // auth_init is sent synchronously before runHandshake reaches its first await.
    // auth_init is a positional 4-element array; binding_mode is index 2.
    const init = decode(socket.sent[0].subarray(4)) as unknown[];
    expect(init[2]).toBe(0x01);
    socket.simulateClose(new Error('stop'));
    await expect(handshake).rejects.toThrow();
  });

  it('accepts a challenge signed for the exact TCP TLS exporter (P1)', async () => {
    const exporter: Uint8Array = new Uint8Array(32).fill(9);
    const socket = new FakeSocket();
    const framer = new WsFramer(socket);
    const sessionId = new Uint8Array(32).fill(0x44);
    const expiresAtNs = 1_830_000_000_000_000_000n;
    const clientNonce: Uint8Array = new Uint8Array(CLIENT_NONCE);
    const serverNonce: Uint8Array = new Uint8Array(SERVER_NONCE);
    const salt: Uint8Array = new Uint8Array(SALT);
    const signedChallengeFields: { salt: Uint8Array; memoryKb: number; time: number; parallelism: number; argon2Version: number; serverNonce: Uint8Array } = {
      salt, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism,
      argon2Version: KDF.argon2Version, serverNonce,
    };
    socket.messageHandler(frame(challengeV2(clientNonce, exporter, 0x01, 0x01, signedChallengeFields)));
    const authMessage = buildAuthMessage(USER, clientNonce, {
      serverNonce, salt, kdf: KDF, transportKind: 0x01, bindingMode: 0x01,
      tlsExporterOrZeros: new Uint8Array(exporter), supportedVersion: 2,
    });
    const { serverKey } = await computeClientProof(platform, PASSWORD, salt, KDF, authMessage);
    const serverSignature = new Uint8Array(createHmac('sha256', serverKey).update(authMessage).digest());
    const identityInputForOk = buildIdentityInput(platform, {
      serverPubKey: TEST_PUB, transportKind: 0x01, bindingMode: 0x01, tlsExporterOrZeros: exporter,
      authMessage, sessionId, expiresAtNs,
    });
    const expectedIdentity = signEd25519(identityInputForOk, TEST_SEED);
    socket.messageHandler(frame([serverSignature, TEST_PUB, expectedIdentity, sessionId, expiresAtNs]));
    const handshake = runHandshake(platform, framer, USER, PASSWORD, tlsExporterBinding(0x01, exporter));
    const result = await handshake;
    expect(result.sessionId).toEqual(sessionId);
    expect(result.serverPubKey).toEqual(TEST_PUB);
    expect(socket.sent).toHaveLength(2);
    const sent = decode(socket.sent[1].subarray(4)) as { client_proof: Uint8Array };
    const { clientProof: expectedProof } = await computeClientProof(platform, PASSWORD, SALT, KDF, authMessage);
    expect(sent.client_proof).toEqual(expectedProof);
  });

  it('rejects a challenge signed for a different TLS exporter before Argon2 or proof (N8)', async () => {
    const exporter: Uint8Array = new Uint8Array(32).fill(9);
    const signedExporter = new Uint8Array(32).fill(0x7f);
    const socket = new FakeSocket();
    const framer = new WsFramer(socket);
    socket.messageHandler(
      frame(challengeV2(CLIENT_NONCE, signedExporter, 0x01, 0x01, { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism, argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE })),
    );
    let argon2Calls = 0;
    const trackedPlatform = {
      ...platform,
      argon2id: async (password: Uint8Array, salt: Uint8Array) => {
        argon2Calls += 1;
        return platform.argon2id(password, salt, { memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism });
      },
    } as Platform;
    const handshake = runHandshake(
      trackedPlatform,
      framer,
      USER,
      PASSWORD,
      tlsExporterBinding(0x01, exporter),
    );
    await expect(handshake).rejects.toThrow(/identity_sig_invalid/);
    expect(argon2Calls).toBe(0);
    expect(socket.sent).toHaveLength(1); // No password-derived app payload reached the fake peer.
  });

  it('hashes zeros for a non-exporter binding even if the exporter field is set', async () => {
    const socket = new FakeSocket();
    const framer = new WsFramer(socket);
    socket.messageHandler(
      frame(challengeV2(CLIENT_NONCE, new Uint8Array(32), 0x02, 0x02, { salt: SALT, memoryKb: KDF.memoryKb, time: KDF.time, parallelism: KDF.parallelism, argon2Version: KDF.argon2Version, serverNonce: SERVER_NONCE })),
    );
    const binding = browserWsBinding();
    binding.exporter.fill(0x7f);
    const handshake = runHandshake(platform, framer, USER, PASSWORD, binding);
    await vi.waitFor(() => expect(socket.sent).toHaveLength(2), { timeout: 30_000 });
    expect(socket.sent.length).toBe(2);
    const sent = decode(socket.sent[1].subarray(4)) as {
      client_proof: Uint8Array;
    };
    socket.simulateClose(new Error('stop'));
    await expect(handshake).rejects.toThrow();

    // The pre-exporter form: no exporter in the auth_message at all.
    const authMessage = buildAuthMessage(USER, CLIENT_NONCE, {
      serverNonce: SERVER_NONCE,
      salt: SALT,
      kdf: KDF,
      transportKind: TRANSPORT_KIND_WS,
      bindingMode: 0x02,
      supportedVersion: 2,
    });
    const { clientProof } = await computeClientProof(
      platform,
      PASSWORD,
      SALT,
      KDF,
      authMessage,
    );
    expect(new Uint8Array(sent.client_proof)).toEqual(clientProof);
  });
});
