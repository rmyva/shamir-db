/**
 * The REST session against a real server: ping, a batch over HTTPS with the
 * certificate pinned from the control connection, and a refused operation.
 */

import { describe, it, expect, beforeAll, afterAll } from 'vitest';

import type { ShamirClient } from '../../../index.js';
import { RestHttpError, write } from '../../../index.js';
import {
  SERVER_AVAILABLE,
  HOST,
  startServer,
  connectAdmin,
  setupDb,
} from '../../e2e-harness.js';
import type { ServerHandle } from '../../e2e-harness.js';

describe.skipIf(!SERVER_AVAILABLE)('e2e REST session (requires release binary)', () => {
  let server: ServerHandle | null = null;
  let client: ShamirClient | null = null;

  beforeAll(async () => {
    server = await startServer({ rest: true });
    try {
      client = await connectAdmin(HOST, server.port);
    } catch (e) {
      console.error('[e2e-rest] connection failed. Server logs:\n' + server.logs());
      throw e;
    }
  }, 60_000);

  afterAll(async () => {
    if (client) {
      try { await client.close(); } catch { /* ok */ }
      client = null;
    }
    if (server) {
      await server.stop();
      server = null;
    }
  }, 15_000);

  it('pings and runs a batch over HTTPS', async () => {
    const db = await setupDb(client!, 'rest');
    const rest = await client!.openRestSession(`${HOST}:${server!.restPort}`);
    await rest.ping();
    const written = await rest.execute(db, {
      id: 'rest-insert',
      queries: { ins: write.insert('items', [{ name: 'over-rest' }]) },
    });
    expect(written.results['ins']).toBeDefined();
  }, 30_000);

  it('refuses a transaction over REST', async () => {
    const rest = await client!.openRestSession(`${HOST}:${server!.restPort}`);
    const refused = rest.request({
      op: 'tx_rollback',
      db: 'default',
      tx_handle: 1,
    });
    await expect(refused).rejects.toBeInstanceOf(RestHttpError);
    await expect(refused).rejects.toMatchObject({ status: 403 });
  }, 30_000);
});
