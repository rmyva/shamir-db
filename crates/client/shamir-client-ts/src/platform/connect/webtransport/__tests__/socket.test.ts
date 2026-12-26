import { afterEach, describe, expect, it, vi } from 'vitest';

import { ShamirDbError } from '../../../../core/support/errors.js';
import { WebTransportSocket } from '../socket.js';
import { byteByByte, fakeTransport, type FakeConfig } from './fake-transport.js';

/** `[u32_be length][payload]`. */
function record(...payload: number[]): Uint8Array {
  const out = new Uint8Array(4 + payload.length);
  new DataView(out.buffer).setUint32(0, payload.length);
  out.set(payload, 4);
  return out;
}

function concat(...parts: Uint8Array[]): Uint8Array {
  return Uint8Array.from(parts.flatMap((part) => Array.from(part)));
}

const FIRST = record(1, 2, 3);
const SECOND = record(4, 5, 6, 7, 8);

async function open(config: FakeConfig = {}) {
  const fake = fakeTransport(config);
  const session = new fake.Transport('https://shamir.test:443/');
  const socket = new WebTransportSocket(session, await session.createBidirectionalStream());
  const frames: Uint8Array[] = [];
  const ends: Array<Error | undefined> = [];
  const ended = new Promise<Error | undefined>((resolve) => {
    socket.onMessage((frame) => frames.push(frame));
    socket.onClose((error) => {
      ends.push(error);
      resolve(error);
    });
  });
  return { session, socket, frames, ends, ended };
}

/** Let the stream machinery run what is already queued. */
const settle = (): Promise<void> => new Promise((resolve) => { setImmediate(resolve); });

describe('WebTransportSocket reading', () => {
  it('reassembles records from a cut at every position', async () => {
    const wire = concat(FIRST, SECOND);
    for (let cut = 0; cut <= wire.length; cut += 1) {
      const { session, frames, ended } = await open();
      session.serverSend(wire.slice(0, cut));
      session.serverSend(wire.slice(cut));
      session.serverFin();
      expect(await ended, `cut at ${cut}`).toBeUndefined();
      expect(frames, `cut at ${cut}`).toEqual([FIRST, SECOND]);
    }
  });

  it('reassembles records that arrive byte by byte', async () => {
    const { session, frames, ended } = await open({ cut: byteByByte });
    session.serverSend(concat(FIRST, SECOND));
    session.serverFin();
    expect(await ended).toBeUndefined();
    expect(frames).toEqual([FIRST, SECOND]);
  });

  it('reports an end inside a record, wherever it falls', async () => {
    for (let length = 1; length < FIRST.length; length += 1) {
      const { session, frames, ended } = await open();
      session.serverSend(FIRST.slice(0, length));
      session.serverFin();
      expect((await ended)?.message, `after ${length} bytes`).toBe('truncated frame at close');
      expect(frames).toEqual([]);
    }
  });

  it('refuses a record above the frame limit before its body arrives', async () => {
    const { session, ended } = await open();
    session.serverSend(Uint8Array.of(0x01, 0x00, 0x00, 0x01));
    expect((await ended)?.message).toMatch(/frame too large: 16777217 bytes/);
    expect(session.closeCalls).toBe(1);
  });

  it('takes a record of exactly the frame limit', async () => {
    const LIMIT = 16 * 1024 * 1024;
    const { session, frames, ended } = await open();
    const wire = new Uint8Array(LIMIT + 4);
    new DataView(wire.buffer).setUint32(0, LIMIT);
    wire[wire.length - 1] = 0xab;
    session.serverSend(wire);
    session.serverFin();
    expect(await ended).toBeUndefined();
    expect(frames).toHaveLength(1);
    expect(frames[0]!.length).toBe(LIMIT + 4);
    expect(frames[0]![LIMIT + 3]).toBe(0xab);
  });

  it('takes a zero length as the close marker', async () => {
    const clean = await open();
    clean.session.serverSend(concat(FIRST, record()));
    expect(await clean.ended).toBeUndefined();
    expect(clean.frames).toEqual([FIRST]);

    const trailing = await open();
    trailing.session.serverSend(concat(record(), Uint8Array.of(9)));
    expect((await trailing.ended)?.message).toBe('bytes after close marker');
  });
});

describe('WebTransportSocket ends', () => {
  it('takes a session closed in order as a clean end', async () => {
    const { session, ends, ended } = await open();
    session.serverClose();
    expect(await ended).toBeUndefined();
    expect(ends).toHaveLength(1);
  });

  it('carries the error of a broken connection', async () => {
    const { session, socket, ended } = await open();
    session.serverAbort(new Error('connection lost'));
    expect((await ended)?.message).toBe('connection lost');
    expect(() => socket.send(record(1))).toThrow('connection lost');
  });

  it.each(['bidirectional', 'unidirectional', 'datagram'] as const)(
    'ends the session on a %s from the server',
    async (kind) => {
      const { session, ended } = await open();
      session.serverOpens(kind);
      const error = await ended;
      expect(error).toBeInstanceOf(ShamirDbError);
      expect((error as ShamirDbError).code).toBe('protocol_violation');
      expect(session.closeCalls).toBe(1);
    },
  );
});

describe('WebTransportSocket writing', () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it('hands the stream one write at a time while it is not taken', async () => {
    const { session, socket } = await open();
    session.hold();
    socket.send(record(1));
    socket.send(record(2));
    let drained = false;
    void socket.drained()!.then(() => { drained = true; });
    await settle();
    expect(session.writeCalls).toBe(1);
    expect(drained).toBe(false);

    session.release();
    await socket.drained();
    await settle();
    expect(session.written).toEqual([record(1), record(2)]);
    await socket.close();
  });

  it('closes although the writer is stalled', async () => {
    const { session, socket, ended } = await open();
    session.hold();
    socket.send(record(1));
    vi.useFakeTimers();
    const closing = socket.close();
    expect(() => socket.send(record(2))).toThrow('connection closed');
    await vi.advanceTimersByTimeAsync(2000);
    await closing;
    expect(await ended).toBeUndefined();
    expect(session.closeCalls).toBe(1);
  });
});
