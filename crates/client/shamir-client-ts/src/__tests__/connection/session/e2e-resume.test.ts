/**
 * End-to-end test for `ShamirClient.reconnect()` — the in-memory
 * handle + holder reconnect fast-path (no tickets exist).
 *
 * Connects to a live shamir-server (full SCRAM handshake) as the admin
 * primary login, then reconnects against the SAME server with
 * `reconnectState()` to verify the real wire round-trip
 * end-to-end: the reconnect challenge/proof exchange, the generation
 * increment, the preserved internal identity, and the fresh handle. A
 * STALE handle (already consumed by a later reconnect) and a bogus handle
 * must both fail with `ReconnectRequiredError` — primary login required,
 * never a silent fallback.
 *
 * Skipped automatically when no release server binary is present
 * (SERVER_AVAILABLE from the harness).
 */

import { describe, it, expect, beforeAll, afterAll } from 'vitest';

import type { ShamirClient } from '../../../index.js';
import { reconnect, ReconnectRequiredError, SessionHandle } from '../../../index.js';
import {
  SERVER_BIN,
  SERVER_AVAILABLE,
  HOST,
  ORIGIN,
  startServer,
  connectAdmin,
} from '../../e2e-harness.js';
import type { ServerHandle } from '../../e2e-harness.js';

describe.skipIf(!SERVER_AVAILABLE)(
  'e2e reconnect() (requires release binary)',
  () => {
    let server: ServerHandle | null = null;
    let primary: ShamirClient | null = null;
    let staleState: ReturnType<ShamirClient['reconnectState']> | null = null;

    beforeAll(async () => {
      server = await startServer();
      primary = await connectAdmin(HOST, server.port);
      // Capture BEFORE the live reconnect: after the reconnect succeeds the
      // server invalidates this handle, which is exactly the stale case.
      staleState = primary.reconnectState();
    }, 60_000);

    afterAll(async () => {
      if (primary) {
        try { await primary.close(); } catch { /* ok */ }
        primary = null;
      }
      if (server) {
        try { await server.stop(); } catch { /* ok */ }
        server = null;
      }
    });

    it('SERVER_BIN resolves to an existing release binary when the suite runs', () => {
      expect(SERVER_BIN).toBeDefined();
    });

    it('reconnects with the in-memory reconnect state over the same listener', async () => {
      const handle = primary!.sessionHandle();
      const generationBefore = primary!.generation();
      const identityBefore = primary!.sessionId();

      const reconnected = await reconnect({
        host: HOST,
        port: server!.port,
        ...primary!.reconnectState(),
        tls: { rejectUnauthorized: false },
        origin: ORIGIN,
      });
      try {
        // The session actually works: a real round-trip over the new socket.
        expect(await reconnected.ping()).toBeDefined();
        // Generation incremented exactly once by the reconnect grant.
        expect(reconnected.generation()).toBe(generationBefore + 1n);
        // The internal identity (activation identity) is preserved — it keys
        // the admin HMAC and is DISTINCT from the session handle.
        expect(Buffer.from(reconnected.sessionId()).equals(Buffer.from(identityBefore))).toBe(true);
        // The fresh handle differs from the consumed one.
        expect(reconnected.sessionHandle().toWireString()).not.toBe(handle.toWireString());
      } finally {
        try { await reconnected.close(); } catch { /* ok */ }
      }
    }, 30_000);

    it('reconnect with the STALE (already consumed) handle requires primary login', async () => {
      await expect(
        reconnect({
          host: HOST,
          port: server!.port,
          ...staleState!,
          tls: { rejectUnauthorized: false },
          origin: ORIGIN,
        }),
      ).rejects.toBeInstanceOf(ReconnectRequiredError);
    }, 30_000);

    it('reconnect with a bogus/unknown handle requires primary login', async () => {
      const bogus = SessionHandle.fromBytes(new Uint8Array(32).fill(0xde));
      await expect(
        reconnect({
          host: HOST,
          port: server!.port,
          ...primary!.reconnectState(),
          handle: bogus,
          tls: { rejectUnauthorized: false },
          origin: ORIGIN,
        }),
      ).rejects.toBeInstanceOf(ReconnectRequiredError);
    }, 30_000);
  },
);
