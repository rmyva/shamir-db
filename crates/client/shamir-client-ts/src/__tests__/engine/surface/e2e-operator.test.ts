/**
 * The operator calls against a real server: status, point read, shape
 * statistics, cancellation, replication handshake, online backup, export.
 */

import { describe, it, expect, beforeAll, afterAll } from 'vitest';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';

import type { ShamirClient } from '../../../index.js';
import {
  Batch,
  Query,
  ServerIdentityChangedError,
  ShamirDbError,
  UnknownServerError,
  connect,
  ddl,
  replHello,
  write,
} from '../../../index.js';
import {
  ADMIN_PASSWORD,
  ADMIN_USER,
  HOST,
  ORIGIN,
  SERVER_AVAILABLE,
  connectAdmin,
  startServer,
  uniqueDbName,
  type ServerHandle,
} from '../../e2e-harness.js';

describe.skipIf(!SERVER_AVAILABLE)('e2e operator calls', () => {
  let server: ServerHandle | null = null;
  let admin: ShamirClient;
  let other: ShamirClient;
  let db: string;
  let backupRoot: string | undefined;

  beforeAll(async () => {
    server = await startServer();
    admin = await connectAdmin(HOST, server.port);
    other = await connectAdmin(HOST, server.port);
    db = uniqueDbName('ops');
    await admin.execute('default', { id: 1, queries: { mk: ddl.createDb(db) } });
    await admin.execute(db, { id: 2, queries: { r: ddl.createRepo('main') } });
    await admin.execute(db, { id: 3, queries: { t: ddl.createTable('items', { repo: 'main' }) } });
    await admin.execute(db, Batch.create(4)
      .add('i', write.insert('items', [{ name: 'a' }, { name: 'b' }, { name: 'c' }]))
      .build());
  }, 60_000);

  afterAll(async () => {
    await admin?.close();
    await other?.close();
    await server?.stop();
    if (backupRoot !== undefined) fs.rmSync(backupRoot, { recursive: true, force: true });
  });

  it('operatorStatus describes the server and its repositories', async () => {
    const status = await admin.operatorStatus();
    expect(status.server_version.length).toBeGreaterThan(0);
    expect(status.repositories.some((repo) => repo.db === db && repo.repo === 'main')).toBe(true);
  });

  it('getRecord returns the row of an _id and refuses an unknown one', async () => {
    const read = await admin.execute(db, Batch.create(1).add('r', Query.from('items')).build());
    const row = read.results['r']!.records[0]!;
    expect(await admin.getRecord(db, 'main', 'items', row['_id'] as string)).toMatchObject({ name: row['name'] });
    await expect(admin.getRecord(db, 'main', 'items', new Uint8Array(16).fill(7)))
      .rejects.toMatchObject({ code: 'not_found' });
  });

  it('lists and resets the shape statistics of a repository', async () => {
    await admin.execute(db, Batch.create(1).add('r', Query.from('items')).build());
    const page = await admin.listShapeStats(db, { repo: 'main' });
    expect(page.rows.length).toBeGreaterThan(0);
    await admin.resetShapeStats(db, 'main');
    expect((await admin.listShapeStats(db, { repo: 'main' })).rows).toEqual([]);
  });

  it('lists no journal hold without followers and refuses an unknown id', async () => {
    expect(await admin.listJournalHolds(db, 'main')).toEqual([]);
    await expect(admin.cancelJournalHold(db, 'main', 'unknown')).rejects.toMatchObject({ code: 'not_found' });
  });

  it('cancellation of unknown work is already finished', async () => {
    expect(await admin.cancelRequest(db, 2n ** 62n)).toBe('already_finished');
    expect(await admin.cancelTx(db, 2n ** 62n)).toBe('already_finished');
    expect(await admin.cancelCursorAdmin(db, 2n ** 62n)).toBe('already_finished');
  });

  it('cancels an open transaction of another connection', async () => {
    const tx = await other.txBegin(db, 'main');
    expect(await admin.cancelTx(db, tx.tx_handle)).toBe('cancelled');
    await expect(other.txExecute(db, tx.tx_handle, Batch.create(1).add('r', Query.from('items')).build()))
      .rejects.toBeInstanceOf(ShamirDbError);
  });

  it('cancels the cursor of another connection, after a page size change', async () => {
    const cursor = other.streamCursor(db, Query.from('items').orderByAsc('name'), 1);
    expect((await cursor.next()).value).toMatchObject({ name: 'a' });
    expect((await cursor.setPageSize(1).next()).value).toMatchObject({ name: 'b' });
    expect(await admin.cancelCursorAdmin(db, cursor.cursorId!)).toBe('cancelled');
    await expect(cursor.next()).rejects.toBeInstanceOf(ShamirDbError);
  });

  it('getDdlOpStatus answers null for an unknown operation', async () => {
    expect(await admin.getDdlOpStatus(db, 'main', 'items', '8C2kCzsB2fJy9MiZos1mS')).toBeNull();
  });

  it('waitForVisibility observes a committed position', async () => {
    const opened = await admin.txBegin(db, 'main');
    await admin.txExecute(db, opened.tx_handle,
      Batch.create(1).add('i', write.insert('items', [{ name: 'z-seen' }])).build());
    const info = await admin.txCommit(db, opened.tx_handle, { mode: 'strict' });
    const seen = await admin.waitForVisibility(db, 'main', BigInt(info.commit_version!), { mode: 'strict' });
    expect(seen.state).toBe('visible');
  });

  it('a serializable conflict rejects the later commit', async () => {
    const read = Batch.create(1).add('r', Query.from('items')).build();
    const stage = (name: string) => Batch.create(1).add('i', write.insert('items', [{ name }])).build();
    const one = await admin.txBegin(db, 'main', 'serializable');
    const two = await other.txBegin(db, 'main', 'serializable');
    await admin.txExecute(db, one.tx_handle, read);
    await other.txExecute(db, two.tx_handle, read);
    await admin.txExecute(db, one.tx_handle, stage('z-first'));
    await other.txExecute(db, two.tx_handle, stage('z-second'));
    expect((await admin.txCommit(db, one.tx_handle)).status).toBe('committed');
    await expect(other.txCommit(db, two.tx_handle))
      .rejects.toMatchObject({ code: 'tx_conflict', transaction: { status: 'aborted' } });
  });

  it('refuses an unknown server and a changed identity', async () => {
    const login = {
      host: HOST,
      port: server!.port,
      username: ADMIN_USER,
      password: ADMIN_PASSWORD,
      tls: { rejectUnauthorized: false },
      origin: ORIGIN,
    };
    await expect(connect(login)).rejects.toBeInstanceOf(UnknownServerError);
    await expect(connect({ ...login, trustedPin: new Uint8Array(32).fill(0xa5) }))
      .rejects.toBeInstanceOf(ServerIdentityChangedError);
  });

  it('answers a replication hello', async () => {
    const hello = await admin.repl(replHello('ts-e2e'));
    expect(hello.variant).toBe('hello');
  });

  it('runs an online backup to its end', async () => {
    backupRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'shamir-ts-backup-'));
    const started = await admin.startBackup(db, backupRoot);
    let status = await admin.backupStatus(db);
    for (let i = 0; status.running && i < 600; i += 1) {
      await new Promise((resolve) => setTimeout(resolve, 100));
      status = await admin.backupStatus(db);
    }
    expect(status.running).toBe(false);
    expect(status.backup_id).toBe(started.backup_id);
    expect(status.last_error ?? null).toBeNull();
    expect((await admin.cancelBackup(db)).cancelled).toBe(false);
  }, 90_000);

  it('export without a configured export root is refused, not lost', async () => {
    // One at a time: a rejection nobody awaits yet kills the worker.
    for (const call of [
      () => admin.startExport(db),
      () => admin.exportStatus(db),
      () => admin.cancelExport(db),
    ]) {
      await expect(call()).rejects.toMatchObject({ code: 'unsupported_operation' });
    }
  });
});
