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
import fs from 'node:fs';
import https from 'node:https';
import os from 'node:os';
import path from 'node:path';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { WebSocketServer, type WebSocket as ServerWs } from 'ws';
import { WsFramer } from '../../../core/protocol/framing.js';
import { NodePlatform } from '../../node.js';

/** A self-signed cert whose SAN covers 127.0.0.1 — usable as its own CA. */
function generateCert(dir: string, name: string): { cert: string; key: string } {
  execFileSync('openssl', [
    'req', '-x509', '-nodes', '-newkey', 'rsa:2048', '-days', '1',
    '-keyout', path.join(dir, `${name}.key.pem`),
    '-out', path.join(dir, `${name}.cert.pem`),
    '-subj', `/CN=${name}`,
    '-addext', 'subjectAltName=IP:127.0.0.1,DNS:localhost',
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

describe('loopback WSS peer (real ws, real TLS)', () => {
  let certDir: string;
  let server: { cert: string; key: string };
  let otherCa = '';

  beforeAll(() => {
    certDir = fs.mkdtempSync(path.join(os.tmpdir(), 'shamir-wss-loopback-'));
    // Two independent self-signed certificates: one is served, one is the
    // CA a client could (wrongly) trust instead of a proof.
    server = generateCert(certDir, 'loopback-server');
    otherCa = generateCert(certDir, 'unrelated-ca').cert;
  });

  afterAll(() => {
    fs.rmSync(certDir, { recursive: true, force: true });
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
});
