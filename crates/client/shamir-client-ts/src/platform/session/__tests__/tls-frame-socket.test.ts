import { EventEmitter } from 'node:events';
import { describe, expect, it, vi } from 'vitest';
import type { TLSSocket } from 'node:tls';
import { MAX_FRAME_SIZE_DEFAULT } from '../../../core/protocol/framing.js';
import { TlsFrameSocket } from '../tls-frame-socket.js';

class FakeTls extends EventEmitter {
  destroyed = false;
  destroy = vi.fn((err?: Error) => {
    this.destroyed = true;
    if (err) this.emit('error', err);
    this.emit('close');
  });
  write = vi.fn();
  end = vi.fn();
}

function frame(payload: Uint8Array): Buffer {
  const out = Buffer.alloc(4 + payload.length);
  out.writeUInt32BE(payload.length, 0);
  out.set(payload, 4);
  return out;
}

function setup() {
  const fake = new FakeTls();
  const socket = new TlsFrameSocket(fake as unknown as TLSSocket);
  const messages: Uint8Array[] = [];
  const closes: Array<Error | undefined> = [];
  socket.onMessage((data) => messages.push(data));
  socket.onClose((err) => closes.push(err));
  return { fake, messages, closes };
}

describe('TlsFrameSocket', () => {
  it('delivers a frame split over several chunks, prefix included', () => {
    const { fake, messages } = setup();
    const whole = frame(new Uint8Array([1, 2, 3, 4, 5]));
    fake.emit('data', whole.subarray(0, 2));
    fake.emit('data', whole.subarray(2, 6));
    expect(messages.length).toBe(0);
    fake.emit('data', whole.subarray(6));
    expect(messages.length).toBe(1);
    expect(Array.from(messages[0]!)).toEqual(Array.from(whole));
  });

  it('splits several frames that arrive in one chunk', () => {
    const { fake, messages } = setup();
    const a = frame(new Uint8Array([9]));
    const b = frame(new Uint8Array([8, 7]));
    fake.emit('data', Buffer.concat([a, b]));
    expect(messages.map((m) => Array.from(m))).toEqual([Array.from(a), Array.from(b)]);
  });

  // The ceiling is exclusive: a frame of exactly MAX_FRAME_SIZE_DEFAULT is
  // accepted, so the head alone must not destroy the socket and the body
  // must still be awaited. A minimal body chunk proves the wait; no message
  // is delivered until the whole body arrives.
  it('accepts a declared length of exactly MAX_FRAME_SIZE_DEFAULT', () => {
    const { fake, messages, closes } = setup();
    const head = Buffer.alloc(4);
    head.writeUInt32BE(MAX_FRAME_SIZE_DEFAULT, 0);
    fake.emit('data', Buffer.concat([head, Buffer.from([1])]));
    expect(fake.destroy).not.toHaveBeenCalled();
    expect(closes.length).toBe(0);
    expect(messages.length).toBe(0);
  });

  it('destroys the socket when the declared length exceeds the ceiling', () => {
    const { fake, messages, closes } = setup();
    const head = Buffer.alloc(4);
    head.writeUInt32BE(MAX_FRAME_SIZE_DEFAULT + 1, 0);
    fake.emit('data', head);
    expect(messages.length).toBe(0);
    expect(fake.destroy).toHaveBeenCalledTimes(1);
    expect(closes.length).toBe(1);
    expect(closes[0]).toBeInstanceOf(Error);
  });

  it('treats a zero-length frame as the peer close marker', () => {
    const { fake, messages, closes } = setup();
    fake.emit('data', Buffer.alloc(4));
    expect(messages.length).toBe(0);
    expect(fake.destroy).toHaveBeenCalledTimes(1);
    expect(closes).toEqual([undefined]);
  });

  it('treats bytes after the close marker as a receive error', () => {
    const { fake, closes } = setup();
    fake.emit('data', Buffer.concat([Buffer.alloc(4), Buffer.from([1])]));
    expect(closes[0]).toBeInstanceOf(Error);
    expect(fake.destroy).toHaveBeenCalledTimes(1);
  });

  it('reports close once', () => {
    const { fake, closes } = setup();
    fake.emit('error', new Error('boom'));
    fake.emit('close');
    expect(closes.length).toBe(1);
  });
});


describe('TlsFrameSocket, a frame cut into single bytes', () => {
  // Old code joined the whole chunk list again for every byte: quadratic.
  // Per frame the split prefix and the body are joined once each (two
  // concats), never re-joined on every later chunk.
  it('joins a number of chunks linear in the bytes received', () => {
    const { fake, messages } = setup();
    const whole = frame(new Uint8Array(2000).fill(7));
    const concat = vi.spyOn(Buffer, 'concat');
    for (let i = 0; i < whole.length; i += 1) fake.emit('data', whole.subarray(i, i + 1));
    const joined = concat.mock.calls.reduce((sum, call) => sum + call[0].length, 0);
    const calls = concat.mock.calls.length;
    concat.mockRestore();
    expect(messages).toHaveLength(1);
    expect(Array.from(messages[0]!)).toEqual(Array.from(whole));
    expect(calls).toBeLessThanOrEqual(2);
    expect(joined).toBeLessThanOrEqual(2 * whole.length);
  });
});
