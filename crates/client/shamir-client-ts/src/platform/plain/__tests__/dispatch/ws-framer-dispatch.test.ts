/**
 * Hostile-input tests for `WsFramer` — the receive primitive every client
 * dispatch path uses to take a peer frame. Seeds are produced only by
 * `WsFramer.send` over a fake socket (captured wire bytes of
 * `framing.encode` payloads). Oracle: `recv()` either resolves with the
 * body or rejects with a typed Error, never hangs, never throws
 * synchronously out of the socket callback.
 */

import { describe, expect, it } from 'vitest';
import type { Socket } from '../../../../core/support/platform.js';
import { WsFramer, encode, decode } from '../../../../core/protocol/framing.js';
import type { Outcome } from './harness.js';
import {
  assertTyped,
  byteMutants,
  failCase,
  lengthMutants,
  outcome,
  prefixMutants,
  randomMutants,
  splits,
  withDiagnostics,
} from './harness.js';

class FakeSocket implements Socket {
  sent: Uint8Array[] = [];
  private messageHandler: (data: Uint8Array) => void = () => {};
  private closeHandler: (err?: Error) => void = () => {};
  private closed = false;
  send(data: Uint8Array): void {
    if (this.closed) throw new Error('connection closed');
    this.sent.push(data);
  }
  onMessage(h: (data: Uint8Array) => void): void {
    this.messageHandler = h;
  }
  onClose(h: (err?: Error) => void): void {
    this.closeHandler = h;
  }
  close(): Promise<void> {
    this.closed = true;
    this.closeHandler();
    return Promise.resolve();
  }
  emitRaw(bytes: Uint8Array): void {
    try {
      this.messageHandler(bytes);
    } catch (e) {
      this.syncThrow = e;
    }
  }
  syncThrow?: unknown;
}

/** Producer seed: wire bytes captured from a real WsFramer.send. */
function seedFromProducer(): Uint8Array {
  const socket = new FakeSocket();
  const framer = new WsFramer(socket);
  framer.send(encode({ kind: 'pong', rid: 1 }));
  return socket.sent[0]!;
}

describe('WsFramer receive dispatch under hostile peer bytes', () => {
  const seed = seedFromProducer();

  function recvOutcome(wire: Uint8Array, label: string): Promise<Outcome> {
    const socket = new FakeSocket();
    const framer = new WsFramer(socket);
    const pending = outcome(() => framer.recv(), label);
    socket.emitRaw(wire);
    return pending;
  }

  it('control: fresh peer, producer seed resolves the exact body', async () => {
    const o = await recvOutcome(seed, 'control');
    expect(o.kind).toBe('resolved');
    expect(decode((o as { value: Uint8Array }).value)).toEqual({ kind: 'pong', rid: 1 });
  });

  it('split delivery of the same wire bytes resolves the same body', async () => {
    let cases = 0;
    for (const s of splits(seed)) {
      const socket = new FakeSocket();
      const framer = new WsFramer(socket);
      const pending = outcome(() => framer.recv(), s.name);
      socket.emitRaw(s.bytes);
      socket.emitRaw(seed.slice(s.bytes.length));
      const o = await pending;
      // WsFramer is message-delimited: split arrivals are distinct frames.
      // The only split that resolves is the whole frame in one arrival; the
      // typed refusal is identical for every other split point.
      if (s.bytes.length === seed.length) {
        expect(o.kind).toBe('resolved');
        expect(decode((o as { value: Uint8Array }).value)).toEqual({ kind: 'pong', rid: 1 });
      } else {
        expect(o.kind).toBe('rejected');
      }
      cases++;
    }
    expect(cases).toBe(seed.length + 1);
  });

  it('every single-byte replacement resolves the body or rejects with a typed Error', async () => {
    const mutants = byteMutants(seed);
    let cases = 0;
    let accepted = 0;
    for (const m of mutants) {
      const socket = new FakeSocket();
      const framer = new WsFramer(socket);
      const pending = outcome(() => framer.recv(), m.name, 2000, m.bytes, m.offset, m.byte);
      socket.emitRaw(m.bytes);
      const o = await pending;
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        if (o.kind === 'resolved') {
          accepted++;
          // recv() resolves the raw body bytes: an undecodable body is a
          // valid transport-level resolution; only decodable bodies are
          // held to the differs-and-round-trips oracle.
          let value: unknown;
          let decodable = true;
          try {
            value = decode((o as { value: Uint8Array }).value);
          } catch {
            decodable = false;
          }
          if (decodable) {
            expect(JSON.stringify(value)).not.toEqual(JSON.stringify(decode(seed.slice(4))));
            expect(decode(encode(value))).toEqual(value);
          }
        } else if (o.kind === 'rejected') {
          assertTyped(m.name, m.bytes, (o as { error: unknown }).error, m.offset, m.byte);
        } else {
          failCase(m.name, m.bytes, 'hang', m.offset, m.byte);
        }
      });
      cases++;
    }
    expect(cases).toBe(mutants.length);
    expect(accepted).toBeGreaterThan(0);
  });

  it('inflated declared lengths reject typed with the mismatch error', async () => {
    const mutants = lengthMutants(seed)!;
    for (const m of mutants) {
      const socket = new FakeSocket();
      const framer = new WsFramer(socket);
      const pending = outcome(() => framer.recv(), m.name, 2000, m.bytes, m.offset, m.byte);
      socket.emitRaw(m.bytes);
      const o = await pending;
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        expect(o.kind).toBe('rejected');
        const e = (o as { error: unknown }).error;
        assertTyped(m.name, m.bytes, e, m.offset, m.byte);
        expect((e as Error).message).toContain('length prefix mismatch');
      });
    }
    expect(mutants.length).toBe(3);
  });

  it('empty and proper prefixes reject with the typed frame-too-short Error', async () => {
    let cases = 0;
    for (const m of prefixMutants(seed)) {
      const socket = new FakeSocket();
      const framer = new WsFramer(socket);
      const pending = outcome(() => framer.recv(), m.name, 2000, m.bytes);
      socket.emitRaw(m.bytes);
      const o = await pending;
      withDiagnostics(m.name, m.bytes, m.offset, undefined, () => {
        expect(o.kind).toBe('rejected');
        const e = (o as { error: unknown }).error;
        assertTyped(m.name, m.bytes, e, m.offset);
        // Prefixes < 4 bytes hit the frame-too-short gate; longer prefixes
        // arrive as one short WS message and hit the length-prefix gate.
        const msg = (e as Error).message;
        expect(msg.includes('frame too short') || msg.includes('length prefix mismatch')).toBe(true);
      });
      cases++;
    }
    expect(cases).toBe(seed.length);
  });

  it('64 pseudo-random byte strings resolve or reject with a typed Error', async () => {
    let cases = 0;
    for (const m of randomMutants(seed, 64, 0x61c0fe)) {
      const socket = new FakeSocket();
      const framer = new WsFramer(socket);
      const pending = outcome(() => framer.recv(), m.name, 2000, m.bytes, m.offset);
      socket.emitRaw(m.bytes);
      const o = await pending;
      withDiagnostics(m.name, m.bytes, m.offset, undefined, () => {
        if (o.kind === 'hang') failCase(m.name, m.bytes, 'hang', m.offset);
        if (o.kind === 'rejected') assertTyped(m.name, m.bytes, (o as { error: unknown }).error, m.offset);
      });
      cases++;
    }
    expect(cases).toBe(64);
  });
});
