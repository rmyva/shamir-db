/**
 * Hostile-input tests for the plain TCP frame socket receive path (dispatch of
 * peer bytes at `PlainFrameSocket.drain`). Seeds are captured wire bytes from
 * a real `WsFramer.send`. Delivered frames INCLUDE the 4-byte prefix, so
 * payload assertions decode `frame.subarray(4)`. Oracle per mutant: exactly
 * one complete delivered frame, or a fired close (Error above the ceiling,
 * peer-close marker otherwise) — never a sync throw, never neither.
 */

import { describe, expect, it } from 'vitest';
import { EventEmitter } from 'node:events';
import type { Socket as NetSocket } from "node:net";
import { PlainFrameSocket } from "../../plain-frame-socket.js";
import { WsFramer, encode, decode } from '../../../../core/protocol/framing.js';
import type { Socket } from '../../../../core/support/platform.js';
import {
  byteMutants,
  declaredLength,
  failCase,
  FRAME_CEILING,
  lengthMutants,
  prefixMutants,
  randomMutants,
  rewriteLength,
  splits,
  withDiagnostics,
} from './harness.js';

class ProducerSocket implements Socket {
  sent: Uint8Array[] = [];
  private handler: (data: Uint8Array) => void = () => {};
  private closeHandler: (err?: Error) => void = () => {};
  send(data: Uint8Array): void {
    this.sent.push(data);
  }
  onMessage(h: (data: Uint8Array) => void): void {
    this.handler = h;
  }
  onClose(h: (err?: Error) => void): void {
    this.closeHandler = h;
  }
  close(): Promise<void> {
    this.closeHandler();
    return Promise.resolve();
  }
}

class FakeTls extends EventEmitter {
  destroyed = false;
  writes: Uint8Array[] = [];
  write(data: Uint8Array): void {
    this.writes.push(data);
  }
  end(): void {}
  destroy(err?: Error): void {
    if (this.destroyed) return;
    this.destroyed = true;
    if (err) this.emit('error', err);
    this.emit('close');
  }
}

/** Producer seed: wire bytes captured from a real WsFramer.send. */
function seedFrame(): Uint8Array {
  const socket = new ProducerSocket();
  const framer = new WsFramer(socket);
  framer.send(encode({ kind: 'batch', response: { kind: 'pong' } }));
  return socket.sent[0]!;
}

interface Delivery {
  /** Complete delivered frames, WITH the 4-byte prefix. */
  messages: Uint8Array[];
  closeFired: boolean;
  closeErr: Error | undefined;
  syncThrow: unknown;
  /** Whether the fake transport ended up destroyed (by reader or helper). */
  destroyed: boolean;
}

/**
 * Deliver `arrivals` into a fresh socket. `forceClose` (default true) keeps
 * the old helper behavior of destroying the fake AFTER input so close-based
 * oracles always terminate; pass false to observe what the READER itself
 * does with the stream (e.g. the zero declared length close).
 */
function deliver(seed: Uint8Array, arrivals: Uint8Array[], forceClose = true): Delivery {
  const fake = new FakeTls();
  const socket = new PlainFrameSocket(fake as unknown as NetSocket);
  const messages: Uint8Array[] = [];
  let closeFired = false;
  let closeErr: Error | undefined;
  let syncThrow: unknown;
  socket.onMessage((m) => messages.push(m));
  socket.onClose((err) => {
    closeFired = true;
    closeErr = err;
  });
  try {
    for (const a of arrivals) fake.emit('data', Buffer.from(a));
  } catch (e) {
    syncThrow = e;
  }
  if (forceClose) fake.destroy();
  return { messages, closeFired, closeErr, syncThrow, destroyed: fake.destroyed };
}

/**
 * Exactly one allowed outcome per mutant: one complete delivered frame, or
 * a fired close. Above the ceiling the close must carry the Error.
 */


function assertDelivery(label: string,
  mutant: Uint8Array,
  d: Delivery,
  offset?: number,
  byte?: number,
): void {
  withDiagnostics(label, mutant, offset, byte, () => {
    if (d.syncThrow !== undefined) failCase(label, mutant, `sync throw ${String(d.syncThrow)}`, offset, byte);
    if (d.messages.length > 1) failCase(label, mutant, `delivered ${d.messages.length} frames`, offset, byte);
    const declared = declaredLength(mutant);
    if (d.messages.length === 1) {
      expect([...d.messages[0]!]).toEqual([...mutant]);
      expect(declared).toBe(mutant.length - 4);
      return;
    }
    expect(d.closeFired).toBe(true);
    if (declared > FRAME_CEILING) {
      expect(d.closeErr).toBeInstanceOf(Error);
    }
  });
}

describe('PlainFrameSocket dispatch under hostile peer bytes', () => {
  const seed = seedFrame();
  const seedBody = seed.subarray(4);

  it('control: fresh peer, producer seed delivers exactly the framed message', () => {
    const d = deliver(seed, [seed]);
    expect(d.syncThrow).toBeUndefined();
    expect(d.messages).toHaveLength(1);
    expect([...d.messages[0]!]).toEqual([...seed]);
    expect(decode(d.messages[0]!.subarray(4))).toEqual(decode(seedBody));
  });

  it('split delivery at every split point gives the same framed message as one arrival', () => {
    let cases = 0;
    for (const s of splits(seed)) {
      const rest = seed.slice(s.bytes.length);
      const d = deliver(seed, [s.bytes, rest]);
      if (d.syncThrow !== undefined) failCase(s.name, seed, `sync throw ${String(d.syncThrow)}`, s.offset);
      expect(d.messages).toHaveLength(1);
      expect([...d.messages[0]!]).toEqual([...seed]);
      cases++;
    }
    expect(cases).toBe(seed.length + 1);
  });

  it('every single-byte replacement: one full frame OR a close; accepted bodies differ and round-trip', () => {
    const mutants = byteMutants(seed);
    let cases = 0;
    let accepted = 0;
    let refused = 0;
    for (const m of mutants) {
      const d = deliver(m.bytes, [m.bytes]);
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        assertDelivery(m.name, m.bytes, d, m.offset, m.byte);
        if (d.messages.length === 1) {
          accepted++;
          const body = d.messages[0]!.subarray(4);
          // Transport-level acceptance: the framer is body-agnostic, so an
          // undecodable body is a valid delivery; only decodable bodies are
          // held to the differs-and-round-trips oracle.
          let value: unknown;
          let decodable = true;
          try {
            value = decode(body);
          } catch {
            decodable = false;
          }
          if (decodable) {
            expect(JSON.stringify(value)).not.toEqual(JSON.stringify(decode(seedBody)));
            expect(decode(encode(value))).toEqual(value);
          }
        } else {
          refused++;
        }
      });
      cases++;
    }
    expect(cases).toBe(mutants.length);
    expect(accepted).toBeGreaterThan(0);
    expect(refused).toBeGreaterThan(0);
  });

  it('inflated declared lengths end per source: above-ceiling closes with an Error', () => {
    const mutants = lengthMutants(seed)!;
    for (const m of mutants) {
      const d = deliver(m.bytes, [m.bytes]);
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        expect(d.syncThrow).toBeUndefined();
        expect(d.messages).toHaveLength(0);
        expect(d.closeFired).toBe(true);
        if (declaredLength(m.bytes) > FRAME_CEILING) {
          expect(d.closeErr).toBeInstanceOf(Error);
        }
      });
    }
    expect(mutants.length).toBe(3);
  });

  it('an empty prefix closes cleanly and a proper prefix closes with a truncated-frame error', () => {
    let cases = 0;
    for (const m of prefixMutants(seed)) {
      const d = deliver(m.bytes, [m.bytes]);
      withDiagnostics(m.name, m.bytes, m.offset, undefined, () => {
        expect(d.syncThrow).toBeUndefined();
        expect(d.messages).toHaveLength(0);
        expect(d.closeFired).toBe(true);
        if (m.bytes.length === 0) {
          expect(d.closeErr).toBeUndefined();
        } else {
          expect(d.closeErr?.message).toBe('truncated frame at close');
        }
      });
      cases++;
    }
    expect(cases).toBe(seed.length);
  });

  it('zero declared length is the peer close marker, trailing bytes are reported', () => {
    // Real producer seed with a rewritten real 4-byte header (declared 0):
    // NOT a hand-typed prefix, and delivered with forceClose=false so the
    // close can only come from the reader's own zero-length handling — the
    // helper must not pre-destroy the transport.
    const d = deliver(seed, [rewriteLength(seed, 0)], false);
    expect(d.syncThrow).toBeUndefined();
    expect(d.messages).toHaveLength(0);
    expect(d.closeFired).toBe(true);
    // The reader reports bytes that trail the close marker instead of dropping them.
    expect(d.closeErr?.message).toBe('bytes after close marker');
    expect(d.destroyed).toBe(true);
  });

  it('64 pseudo-random byte strings end in exactly one allowed outcome', () => {
    let cases = 0;
    for (const m of randomMutants(seed, 64, 0x51e5d1)) {
      const d = deliver(m.bytes, [m.bytes]);
      assertDelivery(m.name, m.bytes, d, m.offset);
      cases++;
    }
    expect(cases).toBe(64);
  });
});
