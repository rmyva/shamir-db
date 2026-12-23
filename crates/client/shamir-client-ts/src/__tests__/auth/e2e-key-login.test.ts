/**
 * Key login against a live server: enroll an Ed25519 key over a password
 * session, log in with it over TCP+TLS, native WebSocket and local IPC, and
 * send a request.
 *
 * Skipped when no release server binary exists
 * (`describe.skipIf(!SERVER_AVAILABLE)`).
 */

import { describe, it, expect, beforeAll, afterAll } from 'vitest';

import type { ShamirClient } from '../../index.js';
import {
  Batch,
  Query,
  connectWithKey,
  connectLocalWithKey,
  reconnect,
  reconnectLocal,
  write,
  Ed25519Keypair,
} from '../../index.js';
import {
  SERVER_AVAILABLE,
  HOST,
  ORIGIN,
  ADMIN_USER,
  ADMIN_PASSWORD,
  startMultiListenerServer,
  connectNativeAs,
  setupDb,
} from '../e2e-harness.js';
import type { MultiServerHandle } from '../e2e-harness.js';
import { FailureRecorder, withFailureDiagnostics } from '../connection/support/failure-diagnostics.js';

describe.skipIf(!SERVER_AVAILABLE)('e2e key login (requires release binary)', () => {
  let server: MultiServerHandle | null = null;
  let kid = '';
  let trustedPin = new Uint8Array(32);
  const key = Ed25519Keypair.generate();

  beforeAll(async () => {
    server = await startMultiListenerServer();
    const recorder = new FailureRecorder();
    recorder.mark('admin connect and key enrollment (tcp)');
    await withFailureDiagnostics(recorder, () => server!.logs(), async () => {
      const admin = await connectNativeAs(
        'tcp', HOST, server!.tcpPort, server!.caPem, ADMIN_USER, ADMIN_PASSWORD,
      );
      try {
        const challenge = await admin.beginAuthKeyEnrollment(key.publicKey, 'ts e2e');
        const transcript = admin.authKeyEnrollmentTranscript(key.publicKey, challenge);
        const added = await admin.addAuthKey(challenge.challenge_id, key.publicKey, key.sign(transcript));
        kid = added.key.kid;
        trustedPin = new Uint8Array(admin.trustedPin());
      } finally {
        await admin.close();
      }
    });
  }, 60_000);

  afterAll(async () => {
    if (server) {
      try { await server.stop(); } catch { /* ok */ }
      server = null;
    }
  }, 15_000);

  async function serves(open: () => Promise<ShamirClient>): Promise<void> {
    const recorder = new FailureRecorder();
    recorder.mark('key login');
    await withFailureDiagnostics(recorder, () => server!.logs(), async () => {
      const client = await open();
      try {
        expect(client.sessionId().length).toBe(32);
        expect(await client.ping()).toBeDefined();
      } finally {
        await client.close();
      }
    });
  }

  const login = () => ({ username: ADMIN_USER, kid, credentialKey: key, trustedPin });

  it('password login, key login and reconnect deliver dictionaries that name rows', async () => {
    const tcp = { host: HOST, port: server!.tcpPort };
    const password = () => connectNativeAs('tcp', tcp.host, tcp.port, server!.caPem, ADMIN_USER, ADMIN_PASSWORD);
    const writer = await password();
    const db = await setupDb(writer, 'delivered');
    const add = (row: Record<string, string>) =>
      writer.execute(db, Batch.create('w').add('w', write.insert('items', [row])).build());
    await add({ id: 'first' });

    /** Delivered at this authorization; `word` is written only afterwards. */
    async function uses(client: ShamirClient, word: string): Promise<void> {
      expect(client.dictionaries.fieldMap(db, 'main')?.getId('id')).toBeDefined();
      expect(client.dictionaries.fieldMap(db, 'main')?.getId(word)).toBeUndefined();
      await add({ id: word, [word]: word });
      const reply = await client.execute(db, Batch.create('r').add('r', Query.from('items')).build());
      expect(reply.results['r']!.records).toContainEqual(expect.objectContaining({ id: word, [word]: word }));
      expect(client.dictionaries.fieldMap(db, 'main')?.getId(word)).toBeDefined();
    }

    const recorder = new FailureRecorder();
    recorder.mark('dictionary delivery');
    await withFailureDiagnostics(recorder, () => server!.logs(), async () => {
      const first = await password();
      await uses(first, 'by_password');

      const keyed = await connectWithKey({ ...login(), ...tcp, transport: 'tcp', tls: { ca: server!.caPem } });
      await uses(keyed, 'by_key');
      await keyed.close();

      const resumed = await reconnect({ ...tcp, transport: 'tcp', tls: { ca: server!.caPem }, ...first.reconnectState() });
      await uses(resumed, 'by_reconnect');
      await resumed.close();
      await first.close();
      await writer.close();
    });
  }, 60_000);

  it('over TCP+TLS', async () => {
    await serves(() => connectWithKey({
      ...login(),
      host: HOST,
      port: server!.tcpPort,
      transport: 'tcp',
      tls: { ca: server!.caPem },
    }));
  }, 30_000);

  it('over plain loopback TCP', async () => {
    await serves(() => connectWithKey({
      ...login(),
      host: HOST,
      port: server!.tcpPlainPort,
      transport: 'tcp-plain',
    }));
  }, 30_000);

  it('over the browser-profile WebSocket', async () => {
    await serves(() => connectWithKey({
      ...login(),
      host: HOST,
      port: server!.browserPort,
      origin: ORIGIN,
      tls: { rejectUnauthorized: false },
    }));
  }, 30_000);

  it('over native WebSocket, signed for localhost on a 127.0.0.1 listener', async () => {
    await serves(() => connectWithKey({
      ...login(),
      host: HOST,
      port: server!.wsNativePort,
      transport: 'ws-native',
      tls: { ca: server!.caPem },
      canonicalAuthority: `localhost:${server!.wsNativePort}`,
    }));
  }, 30_000);

  it('over local IPC, and the session reconnects', async () => {
    const addr = server!.ipcAddr;
    await serves(async () => {
      const first = await connectLocalWithKey({ ...login(), addr });
      const state = first.reconnectState();
      await first.ping();
      return reconnectLocal({ addr, ...state });
    });
  }, 30_000);
});
