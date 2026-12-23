/** E2E: `logout` and `kickSessions` against a live server. */

import { describe, it, expect, beforeAll, afterAll } from 'vitest';

import { LoggedOutError, type ShamirClient } from '../../../index.js';
import {
  SERVER_AVAILABLE,
  HOST,
  startServer,
  connectAdmin,
  connectAs,
} from '../../e2e-harness.js';
import type { ServerHandle } from '../../e2e-harness.js';

describe.skipIf(!SERVER_AVAILABLE)('e2e logout and kick (requires release binary)', () => {
  let server: ServerHandle | null = null;
  let admin: ShamirClient | null = null;
  let PORT = 0;
  let counter = 0;
  const password = 'correct horse battery staple';

  beforeAll(async () => {
    server = await startServer();
    PORT = server.port;
    admin = await connectAdmin(HOST, PORT);
  }, 60_000);

  afterAll(async () => {
    try { await admin?.close(); } catch { /* ok */ }
    admin = null;
    await server?.stop();
    server = null;
  }, 15_000);

  /** A fresh account with two sessions. */
  async function twoSessions(): Promise<{ name: string; first: ShamirClient; second: ShamirClient }> {
    counter += 1;
    const name = `logout_${process.pid}_${Date.now()}_${counter}`;
    await admin!.createScramUser(name, password, []);
    const first = await connectAs(HOST, PORT, name, password);
    const second = await connectAs(HOST, PORT, name, password);
    return { name, first, second };
  }

  it('logout ends this session only, kickSessions the rest', async () => {
    const { name, first, second } = await twoSessions();
    expect(await first.logout()).toBe(1);
    await expect(first.ping()).rejects.toBeInstanceOf(LoggedOutError);
    await second.ping();
    // The first family is gone, not only its socket: one is left to end.
    expect(await admin!.kickSessions(name)).toBe(1);
    await expect(second.ping()).rejects.toThrow();
  });

  it('logout with otherSessions ends every session of the user', async () => {
    const { name, first, second } = await twoSessions();
    expect(await first.logout({ otherSessions: true })).toBe(2);
    await expect(second.ping()).rejects.toThrow();
    expect(await admin!.kickSessions(name)).toBe(0);
    await admin!.ping();
  });

  it('kickSessions is refused to a non-superuser', async () => {
    const { name, first, second } = await twoSessions();
    await expect(first.kickSessions(name)).rejects.toMatchObject({ code: 'permission_denied' });
    await second.ping();
    expect(await first.logout({ otherSessions: true })).toBe(2);
  });
});
