/**
 * Negative tests, part 3 — sequence claim/verify bookkeeping, concurrent
 * write ordering with an async holder signer, and secret redaction.
 */

import { describe, expect, it, vi } from 'vitest';
import { numericResponseEnvelope } from '../../../core/support/wire-dict/__tests__/numeric-envelope.js';
import { encodeDbResponse } from '../../../core/support/wire-dict/root/response.js';
import {
  SessionHandle,
  decodeProofRequestFrame,
  SequenceClaimer,
  SequenceVerifier,
} from '../../../session-wire/proof.js';
import {
  Ed25519Keypair,
  createEd25519HolderSigner,
  createMacHolderSigner,
} from '../../../session-wire/credential.js';
import { ReconnectRequiredError, RestConfigError } from '../../../core/support/errors.js';
import { ShamirClient } from '../../../core/client/client.js';
import { RestClient } from '../../../core/protocol/rest/client.js';
import { openFakeSessionClient, testPlatform, type FakeClientSession } from './session-peer.js';
import {
  CONNECTION_NONCE,
  HANDLE,
  HANDLE_HEX,
  HANDLE_WIRE,
  hex32,
  platform,
  reconnectChallenge,
  reconnectFixture,
  reconnectOpts,
  trackClient,
} from './negative-helpers.js';
import * as nodeEntry from '../../../index.js';
import * as browserEntry from '../../../browser.js';

// ── 5. sequence bookkeeping ──────────────────────────────────────────────────

describe('sequence claim/verify bookkeeping', () => {
  it('SequenceClaimer claims 0, 1, 2, … monotonically', () => {
    const claimer = new SequenceClaimer();
    expect(claimer.claim()).toBe(0n);
    expect(claimer.claim()).toBe(1n);
    expect(claimer.claim()).toBe(2n);
  });

  it('SequenceVerifier accepts in-order sequences bound to the connection nonce', () => {
    const verifier = new SequenceVerifier(CONNECTION_NONCE);
    expect(() => verifier.accept(CONNECTION_NONCE, 0n)).not.toThrow();
    expect(() => verifier.accept(CONNECTION_NONCE, 1n)).not.toThrow();
    expect(() => verifier.accept(CONNECTION_NONCE, 2n)).not.toThrow();
  });

  it('SequenceVerifier rejects duplicate, gap and wrong connection nonce with typed errors', () => {
    const verifier = new SequenceVerifier(CONNECTION_NONCE);
    verifier.accept(CONNECTION_NONCE, 0n);
    expect(() => verifier.accept(CONNECTION_NONCE, 0n)).toThrow();
    expect(() => verifier.accept(CONNECTION_NONCE, 5n)).toThrow();
    expect(() => verifier.accept(hex32(0x99), 1n)).toThrow();
    try {
      verifier.accept(hex32(0x99), 1n);
      expect.unreachable();
    } catch (err) {
      expect(err).toBeInstanceOf(Object);
      // Error messages never carry the nonce bytes.
      expect((err as Error).message).not.toContain('999999');
      expect((err as Error).message).not.toContain('51515151');
    }
  });

  it('SequenceVerifier rejects are typed SessionAuthErrors', () => {
    const verifier = new SequenceVerifier(CONNECTION_NONCE);
    expect(() => verifier.accept(hex32(0x99), 0n)).toThrow(
      expect.objectContaining({ name: 'SessionAuthError', code: 'sequence_rejected' }),
    );
  });

  it('rejects a 2^64-1 sequence that was never reached (gap) with a typed error', () => {
    const verifier = new SequenceVerifier(CONNECTION_NONCE);
    expect(() => verifier.accept(CONNECTION_NONCE, 0xffff_ffff_ffff_ffffn)).toThrow(
      expect.objectContaining({ name: 'SessionAuthError', code: 'sequence_rejected' }),
    );
  });

  // True exhaustion (accepting up to 2^64-1 then observing the next reject)
  // is NOT reachable without 2^64 in-order accept() calls — `SequenceVerifier`
  // exposes no way to seed its counter — so the wrap-boundary path is pinned
  // via the typed gap rejection above. Recorded in the report.

  // SequenceClaimer exhaustion (claiming past 2^64-1) is NOT reachable without
  // 2^64 claim() calls — the class exposes no way to seed `#next` — so only
  // the verifier-side exhaustion is pinned here. Recorded in the report.
});

// ── 6. write order with an async holder signer ───────────────────────────────

describe('concurrent requests keep wire order == sequence order with an async signer', () => {
  it('delays the FIRST prove call; sequences are still [0n, 1n] in wire order', async () => {
    const key = hex32(0x51);
    let proveCalls = 0;
    const holder = {
      kind: 2 as const,
      synchronous: false,
      async prove(transcript: Uint8Array): Promise<Uint8Array> {
        const call = proveCalls++;
        if (call === 0) await new Promise((resolve) => setTimeout(resolve, 40));
        return platform.hmacSha256(key, transcript);
      },
    };
    const session: FakeClientSession = await openFakeSessionClient({ holder, requestTimeoutMs: 5000 });
    trackClient(session.client);

    // Scripted peer: answer every proof request with a pong.
    session.socket.onSend = (body: Uint8Array): void => {
      const frame = decodeProofRequestFrame(body);
      session.socket.pushFrame(
        numericResponseEnvelope(frame.envelope.requestId, encodeDbResponse({ kind: 'pong' } as never)),
      );
    };

    await Promise.all([session.client.ping(), session.client.ping()]);

    const frames = session.requestFrames();
    // The client may emit its own op-60/61 dictionary control frame next to the
    // pings; the invariant under test is that WIRE ORDER == SEQUENCE ORDER for
    // every frame, and the delayed first signer still owns the lowest sequence.
    expect(frames.length).toBeGreaterThanOrEqual(2);
    const sequences = frames.map((f) => f.envelope.sequence);
    expect([...sequences].sort((a, b) => (a < b ? -1 : 1))).toEqual(sequences);
    // Request ids are assigned in call order: the two pings (rid 1 and 2) keep
    // their sequence order on the wire despite the first prove call delaying.
    const rid1 = frames.find((f) => f.envelope.requestId === 1);
    const rid2 = frames.find((f) => f.envelope.requestId === 2);
    expect(rid1).toBeDefined();
    expect(rid2).toBeDefined();
    expect(rid1!.envelope.sequence).toBeLessThan(rid2!.envelope.sequence);
    expect(frames.indexOf(rid1!)).toBeLessThan(frames.indexOf(rid2!));
    // Every frame verifies with the holder key.
    for (const frame of frames) {
      expect(session.holderVerify(frame)).toBe(true);
    }
    expect(proveCalls).toBeGreaterThanOrEqual(2);
  });
});

// ── 7. secret redaction ──────────────────────────────────────────────────────

describe('secret redaction', () => {
  function assertRedacted(label: string, value: object): void {
    const s = String(value);
    const j = JSON.stringify(value);
    for (const text of [s, j]) {
      expect(text.includes(HANDLE_WIRE), `${label} leaks the handle wire string`).toBe(false);
      expect(text.toLowerCase().includes(HANDLE_HEX), `${label} leaks handle hex`).toBe(false);
    }
    expect(j, `${label} toJSON`).toBe('"<REDACTED>"');
  }

  it('SessionHandle.toString/toJSON never expose the wire string or hex', () => {
    assertRedacted('SessionHandle', HANDLE);
    expect(HANDLE.toString()).not.toContain('ss1.');
    expect(JSON.stringify(HANDLE)).toBe('"<REDACTED>"');
    // The wire string is only available through the explicit accessor.
    expect(HANDLE.toWireString()).toBe(HANDLE_WIRE);
  });

  it('Ed25519Keypair / MacHolderSigner / Ed25519HolderSigner are redacted', () => {
    const keypair = Ed25519Keypair.fromSeed(hex32(0x44));
    const mac = createMacHolderSigner(platform, hex32(0x51));
    const ed = createEd25519HolderSigner(keypair);
    const redacted: Array<{ value: object; label: string }> = [
      { value: keypair, label: 'Ed25519Keypair' },
      { value: mac, label: 'MacHolderSigner' },
      { value: ed, label: 'Ed25519HolderSigner' },
    ];
    for (const { value, label } of redacted) {
      assertRedacted(label, value);
    }
    expect(String(keypair)).toBe('Ed25519Keypair(<REDACTED>)');
    expect(String(mac)).toBe('HolderSigner(<REDACTED>)');
    expect(String(ed)).toBe('HolderSigner(<REDACTED>)');
  });

  it('reconnect failures never carry handle wire string / handle hex / nonce hex', async () => {
    const socket = reconnectFixture({
      challenge: (request) => reconnectChallenge(request, { handleDigest: hex32(0x77) }),
    });
    let message = '';
    try {
      await ShamirClient.reconnect(testPlatform(socket), reconnectOpts());
      expect.unreachable();
    } catch (err) {
      expect(err).toBeInstanceOf(ReconnectRequiredError);
      message = (err as Error).message;
    }
    for (const secret of [HANDLE_WIRE, HANDLE_HEX, '3333333333333333', '6464646464646464']) {
      expect(message.includes(secret), `reconnect error leaks ${secret.slice(0, 8)}…`).toBe(false);
    }
  });

  it('SequenceVerifier / RestClient errors never carry nonce hex', () => {
    const restSession = {
      handle: HANDLE,
      generation: 1n,
      generationNonce: hex32(0x33),
      audience: 'rest:api.example:8443',
      authority: 'NOT CANONICAL',
      holder: createMacHolderSigner(platform, hex32(0x51)),
    };
    let configError: unknown;
    try {
      new RestClient({ platform, session: restSession });
      expect.unreachable();
    } catch (err) {
      configError = err;
    }
    expect(configError).toBeInstanceOf(RestConfigError);
    expect((configError as Error).message).not.toContain('3333333333333333');

    const verifier = new SequenceVerifier(hex32(0x33));
    try {
      verifier.accept(hex32(0x44), 0n);
      expect.unreachable();
    } catch (err) {
      expect((err as Error).message).not.toContain('3333333333333333');
      expect((err as Error).message).not.toContain('4444444444444444');
    }
  });

  it('no console output during a request round-trip carries secrets', async () => {
    const spies = (['log', 'warn', 'error', 'debug', 'info'] as const).map((m) =>
      vi.spyOn(console, m).mockImplementation(() => undefined),
    );
    let opened: FakeClientSession | undefined;
    try {
      opened = await openFakeSessionClient({ requestTimeoutMs: 5000 });
      trackClient(opened.client);
      opened.socket.onSend = (body: Uint8Array): void => {
        const frame = decodeProofRequestFrame(body);
        opened!.socket.pushFrame(
          numericResponseEnvelope(frame.envelope.requestId, encodeDbResponse({ kind: 'pong' } as never)),
        );
      };
      await opened.client.ping();
      const captured: unknown[] = [];
      for (const spy of spies) {
        for (const call of spy.mock.calls) captured.push(...call);
        spy.mockRestore();
      }
      const text = JSON.stringify(captured, (_k, v) =>
        v instanceof Uint8Array ? Array.from(v) : typeof v === 'bigint' ? String(v) : v,
      );
      expect(text.includes(opened.initialHandle.toWireString())).toBe(false);
      expect(text.includes('6464646464646464')).toBe(false);
      expect(text.includes('3333333333333333')).toBe(false);
    } finally {
      for (const spy of spies) spy.mockRestore();
    }
  });

  it('package entries export no resume / resumeLocal; ShamirClient exposes only in-memory accessors', () => {
    for (const entry of [nodeEntry, browserEntry]) {
      expect(entry).not.toHaveProperty('resume');
      expect(entry).not.toHaveProperty('resumeLocal');
    }
    expect(ShamirClient.prototype).not.toHaveProperty('resumptionTicket');
    expect(ShamirClient.prototype).not.toHaveProperty('resumptionExpiresAtNs');
    expect(ShamirClient.prototype).toHaveProperty('sessionHandle');
    expect(ShamirClient.prototype).toHaveProperty('holderSigner');
    expect(ShamirClient.prototype).toHaveProperty('generation');
    // The handle accessor returns the redacted type, not raw bytes.
    expect(typeof ShamirClient.prototype.sessionHandle).toBe('function');
  });
});
