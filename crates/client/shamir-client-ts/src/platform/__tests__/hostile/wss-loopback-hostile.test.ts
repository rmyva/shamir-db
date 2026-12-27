/**
 * Real loopback WSS peer tests (no fakes): a real `ws` server behind a
 * real TLS listener with an openssl-generated self-signed certificate,
 * against the real `NodePlatform.openSocket` / `NodeSocket` / `WsFramer`
 * stack. Proves the #2586/#2587 client behavior against a hostile or
 * ordinary peer: a trusted `tls.ca` opens, a mismatching certificate
 * without a proof never completes the upgrade, the request carries
 * no `permessage-deflate`, a 17 MiB frame before login, a surplus queue
 * and a 2-byte message followed by frames all end in an observed close.
 *
 * Requires `openssl` (always available in CI); nothing is skipped.
 */

import { execFileSync } from 'node:child_process';
import dns from 'node:dns';
import fs from 'node:fs';
import https from 'node:https';
import os from 'node:os';
import path from 'node:path';
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { WebSocket as RelayWs, WebSocketServer, type WebSocket as ServerWs } from 'ws';
import { WsFramer } from '../../../core/protocol/framing.js';
import { openScramSession } from '../../../core/protocol/session/open.js';
import { NodePlatform } from '../../node.js';

/** A self-signed cert whose SAN covers 127.0.0.1 — usable as its own CA. */
function generateCert(dir: string, name: string, san = 'IP:127.0.0.1,DNS:localhost'): { cert: string; key: string } {
  execFileSync('openssl', [
    'req', '-x509', '-nodes', '-newkey', 'rsa:2048', '-days', '1',
    '-keyout', path.join(dir, `${name}.key.pem`),
    '-out', path.join(dir, `${name}.cert.pem`),
    '-subj', `/CN=${name}`,
    '-addext', `subjectAltName=${san}`,
  ], { stdio: 'ignore', timeout: 30_000 });
  return {
    cert: fs.readFileSync(path.join(dir, `${name}.cert.pem`), 'utf8'),
    key: fs.readFileSync(path.join(dir, `${name}.key.pem`), 'utf8'),
  };
}

interface CapturedPeer {
  ws: ServerWs;
  /** Resolves when the SERVER side observes the peer close. */
  closed: Promise<void>;
}

interface WssHandle {
  port: number;
  /** Resolves with the server socket once the client has upgraded. */
  nextConnection: () => Promise<CapturedPeer>;
  /** `Sec-WebSocket-Extensions` of the last upgrade, and negotiated protocol. */
  lastHeaders: { extensions: string | undefined; protocol: string };
  close: () => Promise<void>;
}

async function startWss(cert: string, key: string): Promise<WssHandle> {
  const server = https.createServer({ cert, key });
  const wss = new WebSocketServer({ server, handleProtocols: () => 'shamir-v1' });
  const lastHeaders: WssHandle['lastHeaders'] = { extensions: undefined, protocol: '' };
  // Registered before listen: a connection can never outrun this handler.
  const connected = new Promise<CapturedPeer>((resolve) => {
    wss.once('connection', (ws, req) => {
      lastHeaders.extensions = req.headers['sec-websocket-extensions'];
      lastHeaders.protocol = String(req.headers['sec-websocket-protocol'] ?? '');
      resolve({ ws, closed: new Promise<void>((done) => ws.once('close', () => done())) });
    });
  });
  await new Promise<void>((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      server.off('error', reject);
      resolve();
    });
  });
  const addr = server.address();
  if (addr === null || typeof addr === 'string') throw new Error('no TCP address');
  return {
    port: addr.port,
    nextConnection: () => connected,
    lastHeaders,
    close: async () => {
      wss.clients.forEach((c) => c.terminate());
      await new Promise<void>((r) => wss.close(() => r()));
      await new Promise<void>((r) => server.close(() => r()));
    },
  };
}

/** `[u32_be length][payload]` as one WS binary message, as the server sends. */
function frame(payloadLength: number, filler = 0xab): Buffer {
  const out = Buffer.alloc(4 + payloadLength);
  out.writeUInt32BE(payloadLength, 0);
  out.fill(filler, 4);
  return out;
}

/**
 * A local-only forwarding intermediary (MITM): terminates TLS with its OWN
 * certificate and relays the decrypted bytes to a fake upstream (a PLAIN
 * ws server, also loopback-only — no external request can happen). The
 * relay proves the intermediary really forwards frames: whatever the old
 * client sent across it would have reached the upstream.
 */
const MITM_HOST = 'db.mitm.test';

/**
 * Test DNS stub: `MITM_HOST` resolves to 127.0.0.1 and nowhere else, so the
 * logical non-loopback host can only ever reach the local intermediary.
 * Handles both lookup forms (`options.all` and the plain callback).
 */
function stubDnsToMitm(): void {
  const realLookup = dns.lookup.bind(dns) as unknown as (...args: unknown[]) => void;
  vi.spyOn(dns, 'lookup').mockImplementation(((...args: unknown[]) => {
    const host = args[0] as string;
    const cb = args[args.length - 1] as
      (err: NodeJS.ErrnoException | null, address: never, family?: number) => void;
    if (host !== MITM_HOST) return realLookup(...args);
    const options = args[1];
    if (options && typeof options === 'object' && (options as { all?: boolean }).all) {
      (cb as unknown as (err: null, addresses: dns.LookupAddress[]) => void)(
        null, [{ address: '127.0.0.1', family: 4 }],
      );
      return;
    }
    cb(null, '127.0.0.1' as never, 4);
  }) as typeof dns.lookup);
}

interface MitmHandle {
  port: number;
  upstreamConnections: number;
  lastClientProtocol: string;
  close: () => Promise<void>;
}

async function startMitm(proxyCert: string, proxyKey: string): Promise<MitmHandle> {
  const upstream = new WebSocketServer({ port: 0, host: '127.0.0.1' });
  let upstreamConnections = 0;
  upstream.on('connection', (ws) => {
    upstreamConnections += 1;
    // The fake upstream answers each frame with one synthetic reply frame.
    ws.once('message', () => ws.send(Buffer.from([0, 0, 0, 2, 0x6f, 0x6b])));
  });
  await new Promise<void>((resolve) => upstream.on('listening', resolve));
  const upstreamAddr = upstream.address();
  if (upstreamAddr === null || typeof upstreamAddr === 'string') throw new Error('no upstream address');

  const tls = https.createServer({ cert: proxyCert, key: proxyKey });
  const wss = new WebSocketServer({ server: tls, handleProtocols: () => 'shamir-v1' });
  let lastClientProtocol = '';
  wss.on('connection', (client) => {
    lastClientProtocol = client.protocol;
    const relay = new RelayWs(`ws://127.0.0.1:${upstreamAddr.port}/shamir/v1/browser`);
    client.on('message', (data, isBinary) => {
      // The relay may still be CONNECTING: queue the frame until it opens.
      if (relay.readyState === RelayWs.OPEN) {
        relay.send(data, { binary: isBinary });
        return;
      }
      relay.once('open', () => relay.send(data, { binary: isBinary }));
    });
    relay.on('message', (data) => client.send(data));
    relay.on('error', () => client.close());
    relay.on('close', () => client.close());
    client.on('close', () => relay.close());
  });
  await new Promise<void>((resolve) => tls.listen(0, '127.0.0.1', resolve));
  const addr = tls.address();
  if (addr === null || typeof addr === 'string') throw new Error('no TLS address');
  return {
    port: addr.port,
    get upstreamConnections() {
      return upstreamConnections;
    },
    get lastClientProtocol() {
      return lastClientProtocol;
    },
    close: async () => {
      wss.clients.forEach((c) => c.terminate());
      await new Promise<void>((r) => wss.close(() => r()));
      await new Promise<void>((r) => tls.close(() => r()));
      upstream.clients.forEach((c) => c.terminate());
      await new Promise<void>((r) => upstream.close(() => r()));
    },
  };
}

describe('loopback WSS peer (real ws, real TLS)', () => {
  let certDir: string;
  let server: { cert: string; key: string };
  let proxy: { cert: string; key: string };
  let otherCa = '';

  beforeAll(() => {
    certDir = fs.mkdtempSync(path.join(os.tmpdir(), 'shamir-wss-loopback-'));
    // Two independent self-signed certificates: one is served, one is the
    // CA a client could (wrongly) trust instead of a proof.
    server = generateCert(certDir, 'loopback-server');
    proxy = generateCert(certDir, 'mitm-proxy', `DNS:${MITM_HOST},IP:127.0.0.1`);
    otherCa = generateCert(certDir, 'unrelated-ca').cert;
  });

  afterAll(() => {
    fs.rmSync(certDir, { recursive: true, force: true });
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('opens with a trusted tls.ca and requests no permessage-deflate', async () => {
    const wss = await startWss(server.cert, server.key);
    try {
      const socket = await NodePlatform.openSocket(
        `wss://127.0.0.1:${wss.port}/shamir/v1/browser`, { ca: server.cert },
      );
      expect(wss.lastHeaders.extensions).toBeUndefined();
      expect(wss.lastHeaders.protocol).toBe('shamir-v1');
      await socket.close();
    } finally {
      await wss.close();
    }
  });

  it('never upgrades on a mismatching certificate without a proof', async () => {
    const wss = await startWss(server.cert, server.key);
    try {
      // `otherCa` did not issue the served certificate: no verified identity,
      // so the TLS handshake must fail and no WebSocket upgrade may land.
      await expect(
        NodePlatform.openSocket(
          `wss://127.0.0.1:${wss.port}/shamir/v1/browser`, { ca: otherCa },
        ),
      ).rejects.toThrow();
      // No upgrade landed, so the server never saw a handshake.
      expect(wss.lastHeaders.protocol).toBe('');
    } finally {
      await wss.close();
    }
  });

  it('a 17 MiB frame before login closes the socket', async () => {
    const wss = await startWss(server.cert, server.key);
    try {
      const socket = await NodePlatform.openSocket(
        `wss://127.0.0.1:${wss.port}/shamir/v1/browser`, { ca: server.cert },
      );
      const framer = new WsFramer(socket);
      const peer = await wss.nextConnection();
      // Send only after the client framer exists, so nothing is drained first.
      peer.ws.send(frame(17 * 1024 * 1024));
      await peer.closed;
      await expect(framer.recv()).rejects.toThrow();
      await socket.close();
    } finally {
      await wss.close();
    }
  });

  it('a surplus frame queue before login closes the socket', async () => {
    const wss = await startWss(server.cert, server.key);
    try {
      const socket = await NodePlatform.openSocket(
        `wss://127.0.0.1:${wss.port}/shamir/v1/browser`, { ca: server.cert },
      );
      const framer = new WsFramer(socket);
      const peer = await wss.nextConnection();
      // 25 x 4096-byte frames, all unread: over the 64 KiB pre-auth queue.
      for (let i = 0; i < 25; i++) peer.ws.send(frame(4096));
      await peer.closed;
      await expect(framer.recv()).rejects.toThrow(/too many unread frames/);
      await socket.close();
    } finally {
      await wss.close();
    }
  });

  it('a 2-byte message followed by 100 frames closes the socket', async () => {
    const wss = await startWss(server.cert, server.key);
    try {
      const socket = await NodePlatform.openSocket(
        `wss://127.0.0.1:${wss.port}/shamir/v1/browser`, { ca: server.cert },
      );
      const framer = new WsFramer(socket);
      const peer = await wss.nextConnection();
      peer.ws.send(Buffer.from([1, 2]));
      for (let i = 0; i < 100; i++) peer.ws.send(frame(8));
      await peer.closed;
      await expect(framer.recv()).rejects.toThrow(/frame too short/);
      await socket.close();
    } finally {
      await wss.close();
    }
  });

  it('openScramSession refuses a non-loopback host before dialing the intermediary', async () => {
    const mitm = await startMitm(proxy.cert, proxy.key);
    stubDnsToMitm();
    try {
      const refused = openScramSession(NodePlatform, {
        host: MITM_HOST,
        port: mitm.port,
        username: 'probe',
        password: 'not-real',
        trustedPin: new Uint8Array(32),
        tls: { rejectUnauthorized: false },
      });
      // The production gate in NodePlatform.openSocket checks the logical
      // hostname BEFORE DNS resolution and before any socket exists.
      await expect(refused).rejects.toThrow(/loopback-only/);
      expect(mitm.upstreamConnections).toBe(0);
    } finally {
      await mitm.close();
    }
  });

  it('control: the intermediary forwards frames over the logical host', async () => {
    const mitm = await startMitm(proxy.cert, proxy.key);
    stubDnsToMitm();
    try {
      // Same logical host; the intermediary's own certificate is trusted
      // via tls.ca and names the host (SAN DNS:db.mitm.test).
      const socket = await NodePlatform.openSocket(
        `wss://${MITM_HOST}:${mitm.port}/shamir/v1/browser`, { ca: proxy.cert },
      );
      const framer = new WsFramer(socket);
      framer.send(new Uint8Array([1, 2, 3]));
      // The synthetic frame crossed TLS termination and reached the upstream.
      await expect(framer.recv()).resolves.toEqual(new Uint8Array([0x6f, 0x6b]));
      expect(mitm.upstreamConnections).toBe(1);
      await socket.close();
    } finally {
      await mitm.close();
    }
  });
});
