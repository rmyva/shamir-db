/**
 * What a WebSocket peer may get from the client: no skipped certificate check
 * on the unbound `ws-browser` profile, and no unbounded frames or queue.
 * `ws` and the sockets are fakes: no network.
 */

import { EventEmitter } from 'node:events';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { MAX_FRAME_SIZE_DEFAULT, WsFramer } from '../../core/protocol/framing.js';
import type { Socket } from '../../core/support/platform.js';

class FakeWs extends EventEmitter {
  static instances: FakeWs[] = [];
  binaryType = '';
  args: unknown[];
  constructor(...args: unknown[]) {
    super();
    this.args = args;
    FakeWs.instances.push(this);
  }
  get options(): Record<string, unknown> {
    return this.args[2] as Record<string, unknown>;
  }
}

async function setup() {
  FakeWs.instances = [];
  vi.doMock('ws', () => ({ default: FakeWs }));
  return {
    ...(await import('../node.js')),
    ...(await import('../../core/protocol/session/open.js')),
    ...(await import('../../core/protocol/session/key-login.js')),
  };
}

afterEach(() => {
  vi.resetModules();
  vi.doUnmock('ws');
  vi.unstubAllGlobals();
});

describe('ws-browser certificate check (Node)', () => {
  const skip = { rejectUnauthorized: false };

  it('refuses to skip it for a non-loopback host, before any socket', async () => {
    const { NodePlatform } = await setup();
    for (const host of ['db.example', '10.0.0.5', '[2001:db8::1]']) {
      const p = NodePlatform.openSocket(`wss://${host}:1/shamir/v1/browser`, skip);
      p.catch(() => undefined);
      expect(FakeWs.instances).toHaveLength(0);
      await expect(p).rejects.toThrow(/'tcp' or 'ws-native'/);
    }
  });

  it('applies to password login, key login and reconnect', async () => {
    const { NodePlatform, openScramSession, openKeyLoginConnect, openReconnectConnect } = await setup();
    const base = { host: 'db.example', port: 1, tls: skip, trustedPin: new Uint8Array(32) };
    const logins = [
      () => openScramSession(NodePlatform, { ...base, username: 'a', password: 'p' }),
      () => openKeyLoginConnect(NodePlatform, { ...base, username: 'a' } as never),
      () => openReconnectConnect(NodePlatform, base as never),
    ];
    for (const login of logins) {
      await expect(login()).rejects.toThrow(/loopback-only/);
    }
    expect(FakeWs.instances).toHaveLength(0);
  });

  it('still allows it on loopback, and passes the limits to ws', async () => {
    const { NodePlatform } = await setup();
    for (const host of ['127.0.0.1', 'localhost', '[::1]']) {
      const p = NodePlatform.openSocket(`wss://${host}:1/shamir/v1/browser`, skip);
      const ws = FakeWs.instances.at(-1)!;
      expect(ws.options.rejectUnauthorized).toBe(false);
      expect(ws.options.perMessageDeflate).toBe(false);
      expect(ws.options.maxPayload).toBe(MAX_FRAME_SIZE_DEFAULT + 4);
      ws.emit('open');
      await p;
    }
    expect(FakeWs.instances).toHaveLength(3);
  });

  it('hands tls.ca to ws', async () => {
    const { NodePlatform, dialEndpoint, endpointFromOptions } = await setup();
    const endpoint = endpointFromOptions({ host: 'db.example', port: 1, tls: { ca: 'PEM' } });
    const p = dialEndpoint(NodePlatform, endpoint, 0);
    const ws = FakeWs.instances[0]!;
    expect(ws.options.ca).toBe('PEM');
    expect(ws.options.rejectUnauthorized).toBe(true);
    ws.emit('open');
    await p;
  });

  it('is refused as tls.ca by the browser platform', async () => {
    const ctor = vi.fn();
    vi.stubGlobal('WebSocket', ctor);
    const { BrowserPlatform } = await import('../browser.js');
    await expect(BrowserPlatform.openSocket('wss://db.example/x', { ca: 'PEM' })).rejects.toThrow(/tls\.ca/);
    expect(ctor).not.toHaveBeenCalled();
  });
});

describe('a text message on the browser WebSocket', () => {
  // `new Uint8Array("9999")` would allocate what the digits name.
  it('is not taken for a frame', async () => {
    const listeners = new Map<string, (ev: unknown) => void>();
    vi.stubGlobal('WebSocket', class {
      binaryType = '';
      addEventListener(type: string, h: (ev: unknown) => void) {
        listeners.set(type, h);
      }
      removeEventListener() {}
    });
    const { BrowserPlatform } = await import('../browser.js');
    const opening = BrowserPlatform.openSocket('wss://db.example/x', {});
    listeners.get('open')!({});
    const socket = await opening;
    const messages: Uint8Array[] = [];
    socket.onMessage((data) => messages.push(data));
    listeners.get('message')!({ data: '9999' });
    listeners.get('message')!({ data: new Uint8Array([1]).buffer });
    expect(messages).toEqual([new Uint8Array([1])]);
  });
});

describe('WsFramer limits', () => {
  function fakePeer() {
    let deliver: (data: Uint8Array) => void = () => {};
    const close = vi.fn(async () => {});
    const socket: Socket = {
      send: () => {},
      onMessage: (h) => {
        deliver = h;
      },
      onClose: () => {},
      close,
    };
    const framer = new WsFramer(socket);
    const frame = (length: number): void => {
      const message = new Uint8Array(4 + length);
      new DataView(message.buffer).setUint32(0, length, false);
      deliver(message);
    };
    return { framer, close, frame, raw: (bytes: Uint8Array) => deliver(bytes) };
  }

  it('accepts a frame of exactly 16 MiB to a waiting reader', async () => {
    const peer = fakePeer();
    peer.framer.markAuthenticated();
    const pending = peer.framer.recv();
    peer.frame(16 * 1024 * 1024);
    const body = await pending;
    expect(body.length).toBe(16 * 1024 * 1024);
    expect(peer.close).not.toHaveBeenCalled();
  });

  it('closes on a frame above 16 MiB, even with a reader waiting', async () => {
    const peer = fakePeer();
    peer.framer.markAuthenticated();
    const pending = peer.framer.recv();
    peer.frame(16 * 1024 * 1024 + 1);
    await expect(pending).rejects.toThrow(/frame too large/);
    expect(peer.close).toHaveBeenCalled();
  });

  it('closes and drops the queue on a series of unread frames before login', async () => {
    const peer = fakePeer();
    for (let i = 0; i < 20; i++) peer.frame(4096);
    expect(peer.close).toHaveBeenCalledTimes(1);
    await expect(peer.framer.recv()).rejects.toThrow(/too many unread frames/);
  });

  it('counts empty frames against the queue too', async () => {
    const peer = fakePeer();
    for (let i = 0; i < 1024; i++) peer.frame(0);
    expect(peer.close).not.toHaveBeenCalled();
    peer.frame(0);
    expect(peer.close).toHaveBeenCalledTimes(1);
    await expect(peer.framer.recv()).rejects.toThrow(/too many unread frames/);
  });

  it('closes only past 64 MiB of unread frames after login', async () => {
    const big = 16 * 1024 * 1024 - 64; // + 64 per-frame charge fills exactly
    const peer = fakePeer();
    peer.framer.markAuthenticated();
    for (let i = 0; i < 4; i++) peer.frame(big);
    expect(peer.close).not.toHaveBeenCalled();
    expect((await peer.framer.recv()).length).toBe(big);

    peer.frame(big);
    expect(peer.close).not.toHaveBeenCalled();
    expect((await peer.framer.recv()).length).toBe(big);

    peer.frame(big + 1);
    expect(peer.close).toHaveBeenCalledTimes(1);
    // The queue is dropped, not handed out.
    await expect(peer.framer.recv()).rejects.toThrow();
  });

  it('keeps the same series after login, and frees the queue as it is read', async () => {
    const peer = fakePeer();
    peer.framer.markAuthenticated();
    for (let i = 0; i < 20; i++) peer.frame(4096);
    for (let i = 0; i < 20; i++) expect(await peer.framer.recv()).toHaveLength(4096);
    expect(peer.close).not.toHaveBeenCalled();
  });

  it('queues nothing after a framing error', async () => {
    const peer = fakePeer();
    peer.raw(new Uint8Array(2));
    for (let i = 0; i < 100; i++) peer.frame(8);
    expect(peer.close).toHaveBeenCalledTimes(1);
    await expect(peer.framer.recv()).rejects.toThrow(/frame too short/);
  });
});
