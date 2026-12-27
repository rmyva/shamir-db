/** `transport: 'webtransport'` from the client's side, over a fake `WebTransport`. */

import { decode } from '@msgpack/msgpack';
import { afterEach, describe, expect, it, vi } from 'vitest';

import { openFakeSessionClient } from '../../../../__tests__/connection/session-wire/session-peer.js';
import { connect } from '../../../../browser.js';
import { authKeyChannelKind } from '../../../../core/builders/admin/auth-key/channel.js';
import { reply, request } from '../../../../core/client/__tests__/parity/harness.js';
import { webTransportBinding } from '../../../../core/protocol/session/binding.js';
import { endpointFromOptions } from '../../../../core/protocol/session/open.js';
import {
  ConnectionLostError,
  LoginRefusedError,
  ShamirTimeoutError,
  WebTransportUnavailableError,
} from '../../../../core/support/errors.js';
import { byteByByte, fakeTransport, type FakeConfig } from './fake-transport.js';

const LOGIN = {
  host: 'shamir.test',
  port: 443,
  username: 'reader',
  password: 'not sent',
  transport: 'webtransport',
} as const;

async function session(config: FakeConfig = {}, requestTimeoutMs = 30_000) {
  let fake!: ReturnType<typeof fakeTransport>;
  const opened = await openFakeSessionClient({
    requestTimeoutMs,
    webTransport: (peer) => {
      fake = fakeTransport({ ...config, peer });
      return fake.Transport;
    },
  });
  return { ...opened, transport: fake.sessions[0]! };
}

afterEach(() => {
  vi.unstubAllGlobals();
});

describe('webtransport session', () => {
  it('runs a session over one stream cut into single bytes', async () => {
    const opened = await session({ cut: byteByByte });
    expect(opened.transport.url).toBe('https://shamir.test:443/shamir/v1/browser');
    expect(opened.transport.init).toEqual({ allowPooling: false, requireUnreliable: true });
    expect(opened.challenge).toMatchObject({
      transportKind: 0x04,
      bindingMode: 0x02,
      listenerProfile: 'quic',
      origin: 'https://shamir.test',
    });

    const pong = opened.client.ping();
    await request(opened);
    reply(opened, { kind: 'pong' });
    await expect(pong).resolves.toMatchObject({ kind: 'pong' });
    await opened.client.close();
    expect(opened.transport.closeCalls).toBe(1);
  });

  it('reports a connection closed in the middle of a reply', async () => {
    const opened = await session();
    const lost = opened.client.ping().catch((error: unknown) => error);
    await request(opened);
    opened.transport.serverSend(Uint8Array.of(0, 0, 0, 9, 1, 2));
    opened.transport.serverFin();
    const error = await lost;
    expect(error).toBeInstanceOf(ConnectionLostError);
    expect((error as Error).message).toBe('truncated frame at close');
  });

  it('sends nothing more while the writer is stalled', async () => {
    const opened = await session({}, 500);
    const before = opened.transport.writeCalls;
    opened.transport.hold();
    const calls = [opened.client.ping(), opened.client.ping()];
    for (const call of calls) await expect(call).rejects.toBeInstanceOf(ShamirTimeoutError);
    expect(opened.transport.writeCalls).toBe(before + 1);
    await opened.client.close();
  });
});

describe('webtransport login and dial', () => {
  it('announces the browser binding and reports a refusal as over TCP', async () => {
    let first: Uint8Array | undefined;
    const fake = fakeTransport({
      peer: {
        send: (data) => {
          first = data;
          fake.sessions[0]!.serverFin();
        },
        onMessage: () => undefined,
      },
    });
    await expect(connect({ ...LOGIN, webTransport: { implementation: fake.Transport } }))
      .rejects.toBeInstanceOf(LoginRefusedError);
    const authInit = decode(first!.subarray(4)) as unknown[];
    expect(authInit[0]).toBe('reader');
    expect(authInit[2]).toBe(0x02);
  });

  it('passes on certificate hashes', async () => {
    const serverCertificateHashes = [{ algorithm: 'sha-256' as const, value: new Uint8Array(32).fill(7) }];
    const fake = fakeTransport({ refuse: new Error('nope') });
    await expect(connect({
      ...LOGIN,
      webTransport: { implementation: fake.Transport, serverCertificateHashes },
    })).rejects.toThrow(/WebTransport failed to connect to https:\/\/shamir\.test:443.*nope/);
    expect(fake.sessions[0]!.init?.serverCertificateHashes).toEqual(serverCertificateHashes);
    expect(fake.sessions[0]!.closeCalls).toBe(1);
  });

  it('times out with a word about UDP and drops the session', async () => {
    const fake = fakeTransport({ stallReady: true });
    const error = await connect({
      ...LOGIN,
      connectTimeoutMs: 20,
      webTransport: { implementation: fake.Transport },
    }).catch((e: unknown) => e);
    expect(error).toBeInstanceOf(ShamirTimeoutError);
    expect((error as ShamirTimeoutError).phase).toBe('connect');
    expect((error as Error).message).toMatch(/UDP/);
    expect(fake.sessions[0]!.closeCalls).toBe(1);
  });

  it('names the way out where the runtime has no WebTransport', async () => {
    vi.stubGlobal('WebTransport', undefined);
    const error = await connect(LOGIN).catch((e: unknown) => e);
    expect(error).toBeInstanceOf(WebTransportUnavailableError);
    expect((error as Error).message).toMatch(/quic/);
  });

  it('uses the global WebTransport when the caller passes none', async () => {
    const fake = fakeTransport({ refuse: new Error('from the global') });
    vi.stubGlobal('WebTransport', fake.Transport);
    await expect(connect(LOGIN)).rejects.toThrow('from the global');
    expect(fake.sessions).toHaveLength(1);
  });

  it('refuses options that belong to another transport', () => {
    const base = { host: 'shamir.test', port: 443 };
    expect(() => endpointFromOptions({ ...base, transport: 'webtransport', tls: { rejectUnauthorized: false } }))
      .toThrow(/serverCertificateHashes/);
    expect(() => endpointFromOptions({ ...base, webTransport: {} })).toThrow(/only valid with transport/);
  });

  it('counts as a browser channel for authentication keys', () => {
    expect(authKeyChannelKind(webTransportBinding())).toBe('browser');
  });
});
