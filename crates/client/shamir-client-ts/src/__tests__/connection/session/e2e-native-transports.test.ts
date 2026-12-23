/**
 * End-to-end tests for the native Node session transports (T9-6, matrix rows
 * 1, 2, 6a, 6b for TS Node): TCP+TLS and native WebSocket (`wss://`) against
 * `tls_exporter` listeners, plus reconnect over both and the default browser
 * transport.
 *
 * The whole file is skipped when no release server binary exists
 * (`describe.skipIf(!SERVER_AVAILABLE)`).
 *
 * A successful SCRAM handshake over a `tls_exporter` listener already proves
 * client and server agree on the TLS exporter (it is part of auth_message), so
 * there is no separate exporter-equality assertion.
 */

import { describe, it, expect, beforeAll, afterAll } from 'vitest';

import type { ShamirClient } from '../../../index.js';
import { connect, reconnect, ReconnectRequiredError, SessionHandle, Query, Batch, filter, write } from '../../../index.js';
import {
  SERVER_AVAILABLE,
  HOST,
  ADMIN_USER,
  ADMIN_PASSWORD,
  startMultiListenerServer,
  connectNativeAs,
  connectAdmin,
  readSelfSignedCaPem,
  br,
  setupDb,
  seed,
} from '../../e2e-harness.js';
import type { MultiServerHandle } from '../../e2e-harness.js';
import { FailureRecorder, withFailureDiagnostics } from '../support/failure-diagnostics.js';

describe.skipIf(!SERVER_AVAILABLE)(
  'e2e native transports (requires release binary)',
  () => {
    let server: MultiServerHandle | null = null;
    let admin: ShamirClient | null = null;

    beforeAll(async () => {
      server = await startMultiListenerServer();
      const recorder = new FailureRecorder();
      recorder.mark('admin connect (native tcp)');
      recorder.note('connect target', `${HOST}:${server.tcpPort}`);
      admin = await withFailureDiagnostics(recorder, () => server!.logs(), async () => connectNativeAs(
        'tcp',
        HOST,
        server!.tcpPort,
        server!.caPem,
        ADMIN_USER,
        ADMIN_PASSWORD,
      ));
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

    async function smallQuery(client: ShamirClient, label: string): Promise<void> {
      const pong = await client.ping();
      expect(pong).toBeDefined();
      expect(client.sessionId().length).toBe(32);

      const db = await setupDb(client, label);
      await seed(client, db, 'items', [
        { id: 'n1', name: 'one' },
        { id: 'n2', name: 'two' },
      ]);
      const resp = br(await Batch.create('native-select')
        .add('r', Query.from('items'))
        .execute(client, db));
      const ids = resp.results.r.records.map((r) => String(r.id)).sort();
      expect(ids).toEqual(['n1', 'n2']);
    }

    it('numeric wire matrix public API returns typed filtered and projected rows', async () => {
      const db = await setupDb(admin!, 'wire_matrix_ts', ['items']);
      await br(await Batch.create('wire-matrix-insert')
        .add('put', write.insert('items', {
          id: 'wire-a5',
          marker: 'selected',
          wide: '18446744073709551615',
          payload: new Uint8Array([0, 127, 255]) as never,
        }))
        .execute(admin!, db));
      await br(await Batch.create('wire-matrix-other')
        .add('put', write.insert('items', {
          id: 'wire-other',
          marker: 'not-selected',
          wide: '1',
          payload: new Uint8Array([1]) as never,
        }))
        .execute(admin!, db));
      const response = br(await Batch.create('wire-matrix-filtered')
        .add('selected', Query.from('items')
          .where(filter.eq('marker', 'selected'))
          .select(['id', 'marker', 'wide', 'payload']))
        .execute(admin!, db));
      expect(response.results.selected.records).toHaveLength(1);
      expect(response.results.selected.records[0]).toMatchObject({
        id: 'wire-a5',
        marker: 'selected',
        wide: '18446744073709551615',
      });
      expect(response.results.selected.records[0].payload).toEqual(new Uint8Array([0, 127, 255]));
    }, 30_000);

    it('session over TCP+TLS: ping and a small query', async () => {
      await smallQuery(admin!, 'native_tcp');
    }, 30_000);

    it('session over native WebSocket: ping and a small query', async () => {
      const client = await connectNativeAs(
        'ws-native',
        HOST,
        server!.wsNativePort,
        server!.caPem,
        ADMIN_USER,
        ADMIN_PASSWORD,
      );
      try {
        await smallQuery(client, 'native_ws');
      } finally {
        try { await client.close(); } catch { /* ok */ }
      }
    }, 30_000);

    it('default transport still uses the browser profile listener', async () => {
      const client = await connectAdmin(HOST, server!.browserPort);
      try {
        expect(await client.ping()).toBeDefined();
      } finally {
        try { await client.close(); } catch { /* ok */ }
      }
    }, 30_000);

    it('changePassword over TCP+TLS uses the real exporter', async () => {
      const uname = `cpw_tcp_${process.pid}_${Date.now()}`;
      const oldPw = 'old correct horse battery staple';
      const newPw = 'new correct horse battery staple';

      await admin!.createScramUser(uname, oldPw, []);

      const user = await connectNativeAs('tcp', HOST, server!.tcpPort, server!.caPem, uname, oldPw);
      try {
        await user.changePassword(oldPw, newPw, 'revoke_all');
      } finally {
        try { await user.close(); } catch { /* ok */ }
      }

      await expect(
        connectNativeAs('tcp', HOST, server!.tcpPort, server!.caPem, uname, oldPw),
      ).rejects.toThrow();

      const reconnected = await connectNativeAs(
        'tcp',
        HOST,
        server!.tcpPort,
        server!.caPem,
        uname,
        newPw,
      );
      await reconnected.close();
    }, 30_000);

    it('wrong CA is rejected at connect (TCP+TLS)', async () => {
      const otherCa = readSelfSignedCaPem();
      if (otherCa === null) {
        console.warn('[e2e-native-transports] openssl unavailable; skipping wrong-CA assertions');
        return;
      }
      await expect(
        connect({
          host: HOST,
          port: server!.tcpPort,
          username: ADMIN_USER,
          password: ADMIN_PASSWORD,
          transport: 'tcp',
          tls: { ca: otherCa },
          connectTimeoutMs: 5000,
          acceptNewHost: true,
        }),
      ).rejects.toThrow();
      await expect(
        connect({
          host: HOST,
          port: server!.wsNativePort,
          username: ADMIN_USER,
          password: ADMIN_PASSWORD,
          transport: 'ws-native',
          tls: { ca: otherCa },
          connectTimeoutMs: 5000,
          acceptNewHost: true,
        }),
      ).rejects.toThrow();
    }, 30_000);

    it('no CA configured is rejected by default (rejectUnauthorized true)', async () => {
      await expect(
        connect({
          host: HOST,
          port: server!.tcpPort,
          username: ADMIN_USER,
          password: ADMIN_PASSWORD,
          transport: 'tcp',
          connectTimeoutMs: 5000,
          acceptNewHost: true,
        }),
      ).rejects.toThrow();

      const client = await connect({
        host: HOST,
        port: server!.tcpPort,
        username: ADMIN_USER,
        password: ADMIN_PASSWORD,
        transport: 'tcp',
        tls: { rejectUnauthorized: false },
        acceptNewHost: true,
      });
      try {
        expect(await client.ping()).toBeDefined();
      } finally {
        try { await client.close(); } catch { /* ok */ }
      }
    }, 30_000);

    // ─── reconnect (in-memory handle + holder; no tickets) ─────────────────

    it('reconnect over TCP+TLS: ping works, identity preserved, generation incremented', async () => {
      const first = await connectNativeAs(
        'tcp', HOST, server!.tcpPort, server!.caPem, ADMIN_USER, ADMIN_PASSWORD,
      );
      const handle = first.sessionHandle();
      const generationBefore = first.generation();
      const identityBefore = first.sessionId();
      const reconnected = await reconnect({
        host: HOST,
        port: server!.tcpPort,
        ...first.reconnectState(),
        transport: 'tcp',
        tls: { ca: server!.caPem },
      });
      try {
        expect(await reconnected.ping()).toBeDefined();
        expect(Buffer.from(reconnected.sessionId()).equals(Buffer.from(identityBefore))).toBe(true);
        expect(reconnected.generation()).toBe(generationBefore + 1n);
        expect(reconnected.sessionHandle().toWireString()).not.toBe(handle.toWireString());
      } finally {
        try { await reconnected.close(); } catch { /* ok */ }
        try { await first.close(); } catch { /* ok */ }
      }
    }, 30_000);

    it('reconnect over native WebSocket', async () => {
      const first = await connectNativeAs(
        'ws-native', HOST, server!.wsNativePort, server!.caPem, ADMIN_USER, ADMIN_PASSWORD,
      );
      const handle = first.sessionHandle();
      const generationBefore = first.generation();
      const identityBefore = first.sessionId();
      const reconnected = await reconnect({
        host: HOST,
        port: server!.wsNativePort,
        ...first.reconnectState(),
        transport: 'ws-native',
        tls: { ca: server!.caPem },
      });
      try {
        expect(await reconnected.ping()).toBeDefined();
        expect(Buffer.from(reconnected.sessionId()).equals(Buffer.from(identityBefore))).toBe(true);
        expect(reconnected.generation()).toBe(generationBefore + 1n);
        expect(reconnected.sessionHandle().toWireString()).not.toBe(handle.toWireString());
      } finally {
        try { await reconnected.close(); } catch { /* ok */ }
        try { await first.close(); } catch { /* ok */ }
      }
    }, 30_000);

    it('reconnect rejects a bogus handle over TCP+TLS with ReconnectRequiredError', async () => {
      const bogus = SessionHandle.fromBytes(new Uint8Array(32).fill(0xce));
      await expect(
        reconnect({
          host: HOST,
          port: server!.tcpPort,
          ...admin!.reconnectState(),
          handle: bogus,
          transport: 'tcp',
          tls: { ca: server!.caPem },
        }),
      ).rejects.toBeInstanceOf(ReconnectRequiredError);
    }, 30_000);
  },
);
