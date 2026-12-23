/**
 * Every operator call reaches the wire as its own request and returns the
 * typed reply. The peer is scripted; the bytes are the numeric codecs.
 */

import { describe, it, expect, afterEach } from 'vitest';
import type { FakeClientSession } from '../../../../__tests__/connection/session-wire/session-peer.js';
import { replHello, replPull } from '../../../builders/stream/replication.js';
import { batchReply, INC, openSession, reply, request, soleOp } from './harness.js';

const open: FakeClientSession[] = [];
afterEach(async () => {
  while (open.length > 0) await open.pop()!.client.close().catch(() => undefined);
});
async function session(): Promise<FakeClientSession> {
  const s = await openSession();
  open.push(s);
  return s;
}

describe('cancellation', () => {
  for (const [name, call, variant] of [
    ['cancelRequest', (s: FakeClientSession) => s.client.cancelRequest('app', 7), 'cancel_request'],
    ['cancelTx', (s: FakeClientSession) => s.client.cancelTx('app', 2n ** 60n), 'cancel_tx'],
    ['cancelCursorAdmin', (s: FakeClientSession) => s.client.cancelCursorAdmin('app', 9), 'cancel_cursor_admin'],
  ] as const) {
    it(`${name} sends the sole op of a batch and returns the outcome`, async () => {
      const s = await session();
      const pending = call(s);
      const sent = await request(s);
      expect(sent['db']).toBe('app');
      expect(soleOp(sent)['variant']).toBe(variant);
      reply(s, { kind: 'cancel_outcome', outcome: 'already_committing' });
      expect(await pending).toBe('already_committing');
    });
  }

  it('a handle above 2^53 leaves without loss', async () => {
    const s = await session();
    void s.client.cancelTx('app', 2n ** 60n + 1n).catch(() => undefined);
    expect(soleOp(await request(s))['cancel_tx']).toBe(2n ** 60n + 1n);
  });
});

describe('shape statistics', () => {
  it('lists a page', async () => {
    const s = await session();
    const pending = s.client.listShapeStats('app', { repo: 'main', limit: 5 });
    expect(soleOp(await request(s))).toMatchObject({ variant: 'list_shape_stats', repo: 'main', limit: 5 });
    const page = {
      rows: [{ shape_hex: 'ab', executions: 2, total_nanos: 3, errors: 0 }],
      other: { executions: 0, total_nanos: 0, errors: 0 },
      tracked: 1,
      truncated: false,
    };
    reply(s, { kind: 'shape_stats_page', page });
    expect(await pending).toEqual(page);
  });

  it('resets a repository', async () => {
    const s = await session();
    const pending = s.client.resetShapeStats('app', 'main');
    expect(soleOp(await request(s))).toMatchObject({ variant: 'reset_shape_stats', repo: 'main' });
    reply(s, { kind: 'shape_stats_reset' });
    await expect(pending).resolves.toBeUndefined();
  });
});

describe('journal holds', () => {
  it('names the positional rows of a repository', async () => {
    const s = await session();
    const pending = s.client.listJournalHolds('app', 'main');
    expect(soleOp(await request(s))).toMatchObject({ variant: 'list_journal_holds', list_journal_holds: 'main' });
    reply(s, batchReply({
      rowKind: 'result',
      value: [
        'main',
        [['digest', null, null, null, 11, 60], ['f:01:ab', 'replicator', 'ab', 'node-1', 2n ** 60n, 0]],
      ],
    }));
    expect(await pending).toEqual([
      { id: 'digest', account: null, follower_id: null, node_id: null, floor: 11, expires_in_secs: 60 },
      {
        id: 'f:01:ab', account: 'replicator', follower_id: 'ab', node_id: 'node-1',
        floor: 2n ** 60n, expires_in_secs: 0,
      },
    ]);
  });

  it('cancels one by its id', async () => {
    const s = await session();
    const pending = s.client.cancelJournalHold('app', 'main', 'digest');
    expect(soleOp(await request(s))).toMatchObject({
      variant: 'cancel_journal_hold', cancel_journal_hold: 'digest', repo: 'main',
    });
    reply(s, batchReply({ rowKind: 'result', value: ['digest', 'main', true] }));
    await expect(pending).resolves.toBeUndefined();
  });
});

describe('operator status, point read and replication', () => {
  it('operatorStatus returns the snapshot without unset durability members', async () => {
    const s = await session();
    const pending = s.client.operatorStatus();
    expect(await request(s)).toMatchObject({ op: 'status' });
    reply(s, {
      kind: 'status',
      status: {
        server_version: '0.1',
        format_epoch: 1,
        stamp_outcome: 'unchanged',
        uptime_ms: 5,
        role: 'unknown',
        node_id: null,
        replication: [],
        repositories: [{
          db: 'app',
          repo: 'main',
          effective: { wal_commit: 'synced' },
          stored: null,
          wal: {
            backend_mem: true, watermark_w: 1, recoverable_through: 1, pending_versions: 0,
            first_pending_version: null, first_pending_age_ns: null, sync_now_calls: 0,
            sync_rounds: 0, sync_coalesced: 0, sync_errors: 0, sync_duration_ns: 0,
          },
        }],
      },
    });
    const status = await pending;
    expect(status.stamp_outcome).toBe('unchanged');
    expect(status.node_id).toBeNull();
    expect(status.repositories[0]!.effective).toEqual({ wal_commit: 'synced' });
    expect(status.repositories[0]!.stored).toBeNull();
  });

  it('getRecord declares the repo scope and names the row', async () => {
    const s = await session();
    const id = '8C2kCzsB2fJy9MiZos1mS';
    const pending = s.client.getRecord('app', 'main', 'items', id);
    const sent = await request(s);
    expect(sent).toMatchObject({ op: 'get_record', db: 'app', repo: 'main', table: 'items' });
    expect(sent['key']).toHaveLength(16);
    expect(sent['scopes']).toEqual([{ repo: 'main', incarnation: INC }]);
    reply(s, {
      kind: 'record',
      record: { rowKind: 'full', value: { entries: [{ key: 1n, value: 'bolt' }, { key: 2n, value: 4 }] }, id },
    });
    expect(await pending).toEqual({ _id: id, name: 'bolt', qty: 4 });
  });

  it('getRecord of a missing row rejects with not_found', async () => {
    const s = await session();
    const pending = s.client.getRecord('app', 'main', 'items', new Uint8Array(16).fill(7));
    await request(s);
    reply(s, { kind: 'error', code: 'not_found' });
    await expect(pending).rejects.toMatchObject({ code: 'not_found' });
  });

  it('repl sends hello and pull and returns the replies', async () => {
    const s = await session();
    const hello = s.client.repl(replHello('node-b'));
    expect(await request(s)).toMatchObject({ op: 'repl', variant: 'hello', proto_ver: 1, node_id: 'node-b' });
    reply(s, { kind: 'repl', variant: 'hello', leader_epoch: 3, repos: [] });
    expect(await hello).toEqual({ variant: 'hello', leader_epoch: 3, repos: [] });

    const pull = s.client.repl(replPull({ db: 'app', repo: 'main', fromVersion: 2n ** 60n, limit: 10 }));
    expect((await request(s, 2))['from_version']).toBe(2n ** 60n);
    reply(s, { kind: 'repl', variant: 'error', leader_epoch: 3, fault_code: 3 }, 2);
    expect(await pull).toMatchObject({ variant: 'error', fault_code: 3 });
  });
});

describe('online backup and export', () => {
  it('startBackup returns the typed receipt', async () => {
    const s = await session();
    const pending = s.client.startBackup('app', '/backups');
    expect(soleOp(await request(s))).toMatchObject({ variant: 'start_backup', to: '/backups' });
    reply(s, batchReply({ typedReply: 27, op_kind: 'start', payload: { backup_id: 'ob-1', destination: '/backups' } }));
    expect(await pending).toEqual({ backup_id: 'ob-1', destination: '/backups' });
  });

  it('cancelBackup and backupStatus send their own op', async () => {
    const s = await session();
    const cancel = s.client.cancelBackup('app');
    expect(soleOp(await request(s))['variant']).toBe('cancel_backup');
    reply(s, batchReply({ typedReply: 27, op_kind: 'cancel', payload: { cancelled: false } }));
    expect(await cancel).toEqual({ cancelled: false });

    const status = s.client.backupStatus('app');
    expect(soleOp(await request(s, 2))['variant']).toBe('backup_status');
    reply(s, batchReply({ typedReply: 27, op_kind: 'cancel', payload: { cancelled: false } }), 2);
    await expect(status).rejects.toThrow('expected the status backup receipt');
  });

  it('the export trio exports the database of the envelope', async () => {
    const s = await session();
    const start = s.client.startExport('app', { repo: 'main', schemaOnly: true });
    expect(soleOp(await request(s))).toMatchObject({
      variant: 'start_export', database: 'app', repo: 'main', schema_only: true,
    });
    reply(s, batchReply({ typedReply: 0, export_id: 'e1' }));
    expect(await start).toEqual({ export_id: 'e1' });

    const status = s.client.exportStatus('app');
    expect(soleOp(await request(s, 2))['variant']).toBe('export_status');
    reply(s, batchReply({ typedReply: 1, export_id: 'e1', phase: 'done', sections: 1, items: 2, bytes: 3, artifact_name: 'a' }), 2);
    expect(await status).toMatchObject({ phase: 'done', artifact_name: 'a' });

    const cancel = s.client.cancelExport('app');
    expect(soleOp(await request(s, 3))['variant']).toBe('cancel_export');
    reply(s, batchReply({ typedReply: 2, cancelled: true }), 3);
    expect(await cancel).toEqual({ cancelled: true });
  });
});
