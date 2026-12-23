/**
 * End-to-end tests for plain loopback TCP and local IPC transports
 * (T9-8c, matrix rows 1b, 6d, 6e): `profile: plain` listeners —
 * `kind: tcp` on loopback and `kind: unix` (socket path / named pipe).
 *
 * Covers sessions, small query round-trips, reconnect (in-memory handle +
 * holder; no tickets) crossing listeners and binding modes (plain ↔ TLS
 * mismatch refused), reconnect over IPC, and rejection paths
 * (bogus handle, non-loopback host refused before connecting).
 *
 * The whole file is skipped when no release server binary exists
 * (`describe.skipIf(!SERVER_AVAILABLE)`).
 */

import { describe, it, expect, beforeAll, afterAll } from 'vitest';

import type { ShamirClient } from '../../../index.js';
import {
  connect,
  connectLocal,
  reconnect,
  reconnectLocal,
  ReconnectRequiredError,
  SessionHandle,
  Query,
  Batch,
} from '../../../index.js';
import {
  SERVER_AVAILABLE,
  HOST,
  ADMIN_USER,
  ADMIN_PASSWORD,
  startMultiListenerServer,
  connectNativeAs,
  br,
  setupDb,
  seed,
} from '../../e2e-harness.js';
import type { MultiServerHandle } from '../../e2e-harness.js';
import { FailureRecorder, withFailureDiagnostics } from '../support/failure-diagnostics.js';

describe.skipIf(!SERVER_AVAILABLE)(
  'e2e plain TCP + IPC session and reconnect (requires release binary)',
  () => {
    let server: MultiServerHandle | null = null;
    let admin: ShamirClient | null = null;

    beforeAll(async () => {
      server = await startMultiListenerServer();
      const recorder = new FailureRecorder();
      recorder.mark('admin connect (tcp-plain)');
      recorder.note('connect target', `${HOST}:${server.tcpPlainPort}`);
      admin = await withFailureDiagnostics(recorder, () => server!.logs(), async () => connect({
        host: HOST,
        port: server!.tcpPlainPort,
        username: ADMIN_USER,
        password: ADMIN_PASSWORD,
        transport: 'tcp-plain',
        acceptNewHost: true,
      }));
    }, 60_000);

    afterAll(async () => {
      if (admin) {
        try { await admin.close(); } catch { /* ok */ }
        admin = null;
      }
      if (server) {
        try { await server.stop(); } catch { /* ok */ }
        server = null;
      }
    }, 15_000);

    it('session over plain loopback TCP: ping and a small batch', async () => {
      const pong = await admin!.ping();
      expect(pong).toBeDefined();
      expect(admin!.sessionId().length).toBe(32);

      const db = await setupDb(admin!, 'plain_tcp');
      await seed(admin!, db, 'items', [
        { id: 'n1', name: 'one' },
        { id: 'n2', name: 'two' },
      ]);
      const resp = br(await Batch.create('plain-tcp-select')
        .add('r', Query.from('items'))
        .execute(admin!, db));
      const ids = resp.results.r.records.map((r) => String(r.id)).sort();
      expect(ids).toEqual(['n1', 'n2']);
    }, 30_000);

    it('reconnect over plain loopback TCP: identity preserved, generation incremented', async () => {
      const handle = admin!.sessionHandle();
      const generationBefore = admin!.generation();
      const identityBefore = admin!.sessionId();

      const reconnected = await reconnect({
        host: HOST,
        port: server!.tcpPlainPort,
        ...admin!.reconnectState(),
        transport: 'tcp-plain',
      });
      try {
        expect(await reconnected.ping()).toBeDefined();
        expect(reconnected.sessionId().length).toBe(32);
        // Same activation identity; the session HANDLE is the fresh one.
        expect(Buffer.from(reconnected.sessionId()).equals(Buffer.from(identityBefore))).toBe(true);
        expect(reconnected.generation()).toBe(generationBefore + 1n);
        expect(reconnected.sessionHandle().toWireString()).not.toBe(handle.toWireString());
      } finally {
        try { await reconnected.close(); } catch { /* ok */ }
      }
    }, 30_000);

    // The server refuses a reconnect whose connection binding MODE differs
    // from the one the session handle was issued under (no ticket exists, so
    // every reconnect must bind to the same class of listener; a mismatch
    // surfaces as `ReconnectRequiredError` — primary login required).
    it('binding crossing: plain-session reconnect is refused over TLS TCP and vice versa', async () => {
      const plainClient = await connect({
        host: HOST,
        port: server!.tcpPlainPort,
        username: ADMIN_USER,
        password: ADMIN_PASSWORD,
        transport: 'tcp-plain',
        acceptNewHost: true,
      });
      try {
        // Plain-session handle -> TLS TCP listener: binding-mode mismatch.
        await expect(
          reconnect({
            host: HOST,
            port: server!.tcpPort,
            ...plainClient.reconnectState(),
            transport: 'tcp',
            tls: { ca: server!.caPem },
          }),
        ).rejects.toBeInstanceOf(ReconnectRequiredError);
      } finally {
        try { await plainClient.close(); } catch { /* ok */ }
      }

      const tlsClient = await connectNativeAs(
        'tcp',
        HOST,
        server!.tcpPort,
        server!.caPem,
        ADMIN_USER,
        ADMIN_PASSWORD,
      );
      try {
        // TLS-exporter session handle -> plain TCP listener: mismatch again.
        await expect(
          reconnect({
            host: HOST,
            port: server!.tcpPlainPort,
            ...tlsClient.reconnectState(),
            transport: 'tcp-plain',
          }),
        ).rejects.toBeInstanceOf(ReconnectRequiredError);
      } finally {
        try { await tlsClient.close(); } catch { /* ok */ }
      }
    }, 30_000);

    it('IPC session then reconnectLocal over IPC', async () => {
      const first = await connectLocal({
        addr: server!.ipcAddr,
        username: ADMIN_USER,
        password: ADMIN_PASSWORD,
        acceptNewHost: true,
      });
      try {
        const handle = first.sessionHandle();
        const generationBefore = first.generation();
        const identityBefore = first.sessionId();

        const reconnected = await reconnectLocal({
          addr: server!.ipcAddr,
          ...first.reconnectState(),
        });
        try {
          expect(await reconnected.ping()).toBeDefined();
          expect(reconnected.sessionId().length).toBe(32);
          expect(Buffer.from(reconnected.sessionId()).equals(Buffer.from(identityBefore))).toBe(true);
          expect(reconnected.generation()).toBe(generationBefore + 1n);
          expect(reconnected.sessionHandle().toWireString()).not.toBe(handle.toWireString());
        } finally {
          try { await reconnected.close(); } catch { /* ok */ }
        }
      } finally {
        try { await first.close(); } catch { /* ok */ }
      }
    }, 30_000);

    it('reconnect over plain TCP rejects a bogus handle with ReconnectRequiredError', async () => {
      const bogus = SessionHandle.fromBytes(new Uint8Array(32).fill(0xde));
      await expect(
        reconnect({
          host: HOST,
          port: server!.tcpPlainPort,
          ...admin!.reconnectState(),
          handle: bogus,
          transport: 'tcp-plain',
        }),
      ).rejects.toBeInstanceOf(ReconnectRequiredError);
    }, 30_000);

    it('non-loopback host is refused before connecting', async () => {
      await expect(
        connect({
          host: '10.0.0.1',
          port: server!.tcpPlainPort,
          username: ADMIN_USER,
          password: ADMIN_PASSWORD,
          transport: 'tcp-plain',
        }),
      ).rejects.toThrow(/loopback/);
      await expect(
        connect({
          host: 'example.invalid',
          port: server!.tcpPlainPort,
          username: ADMIN_USER,
          password: ADMIN_PASSWORD,
          transport: 'tcp-plain',
        }),
      ).rejects.toThrow(/loopback/);
    }, 10_000);
  },
);
