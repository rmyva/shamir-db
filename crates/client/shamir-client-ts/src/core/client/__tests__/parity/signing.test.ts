/** The client tags gated operations itself, as `sign_op` of the Rust SDK. */

import { describe, it, expect, afterEach } from 'vitest';
import { createHash, createHmac } from 'node:crypto';
import type { FakeClientSession } from '../../../../__tests__/connection/session-wire/session-peer.js';
import { canonicalBatchOp } from '../../../protocol/hmac.js';
import * as publicEntry from '../../../../index.js';
import {
  createFunction,
  createValidator,
  dropFunction,
  dropValidator,
} from '../../../builders/ddl/ddl-func.js';
import { openSession, request, soleOp } from './harness.js';
import { Batch } from '../../../builders/write/batch.js';

const open: FakeClientSession[] = [];
afterEach(async () => {
  while (open.length > 0) await open.pop()!.client.close().catch(() => undefined);
});

const IDENTITY = new Uint8Array(32).fill(0x63);

/** The server's side: HMAC-SHA256 under the key derived from the internal identity. */
function serverTag(canonical: Uint8Array): string {
  const key = createHash('sha256').update('shamir-db hmac key v1\0').update(IDENTITY).digest();
  return createHmac('sha256', key).update(canonical).digest('hex');
}

async function session(): Promise<FakeClientSession> {
  const s = await openSession({ internalIdentity: IDENTITY.slice() });
  open.push(s);
  return s;
}

describe('signOp', () => {
  it('tags an unsigned op for its database and leaves the input alone', async () => {
    const { client } = await session();
    const op = { drop_table: 'old', repo: 'main' };
    const signed = client.signOp('shop', op) as { hmac?: string };
    expect(signed.hmac).toBe(serverTag(canonicalBatchOp('shop', op)));
    expect(op).not.toHaveProperty('hmac');
  });

  it('tags the operations inside a sub-batch and a loop body', async () => {
    const { client } = await session();
    const body = Batch.create().add('d', { drop_function: 'f' }).build();
    const nested = client.signOp('shop', { batch: body }) as any;
    const loop = client.signOp('shop', { over: [1], bind_row: 'x', for_each: body }) as any;
    const tag = serverTag(canonicalBatchOp('shop', { drop_function: 'f' }));
    expect(nested.batch.queries.d.hmac).toBe(tag);
    expect(loop.for_each.queries.d.hmac).toBe(tag);
    expect(body.queries['d']).not.toHaveProperty('hmac');
  });

  it('returns an operation the server cannot gate unchanged', async () => {
    const { client } = await session();
    const op = { from: 'items' };
    expect(client.signOp('shop', op)).toBe(op);
  });

  it('omitted repo is signed as main', async () => {
    const { client } = await session();
    expect((client.signOp('shop', { drop_table: 'old' }) as { hmac?: string }).hmac)
      .toBe((client.signOp('shop', { drop_table: 'old', repo: 'main' }) as { hmac?: string }).hmac);
  });

  it('the signed tag reaches the wire', async () => {
    const s = await session();
    const op = s.client.signOp('shop', { drop_validator: 'v' });
    void s.client.execute('shop', Batch.create().add('d', op).build()).catch(() => undefined);
    expect(soleOp(await request(s))['hmac']).toBe(serverTag(canonicalBatchOp('shop', { drop_validator: 'v' })));
  });
});

describe('gated function and validator builders take the client as signer', () => {
  it('dropFunction, dropValidator, replace, definer and secrets', async () => {
    const { client } = await session();
    const signer = client;
    for (const op of [
      dropFunction('f', { signer, if_exists: true }),
      dropValidator('v', { signer }),
      createFunction('f', { source: 's', lang: 'shamir', replace: true, signer }),
      createFunction('f', { source: 's', lang: 'shamir', security: 'definer', signer }),
      createFunction('f', { source: 's', lang: 'shamir', secret_grants: ['TOKEN'], signer }),
      createValidator('v', { source: 's', lang: 'shamir', replace: true, signer }),
    ]) {
      const { hmac, ...unsigned } = op;
      expect(hmac).toBe(serverTag(canonicalBatchOp('', unsigned as never)));
      expect(op).not.toHaveProperty('signer');
    }
  });
});

describe('public surface', () => {
  it('exports the builder of every operator call', () => {
    for (const name of [
      'cancelRequest', 'cancelTx', 'cancelCursorAdmin', 'listShapeStats', 'resetShapeStats',
      'startBackup', 'backupStatus', 'cancelBackup', 'startExport', 'exportStatus', 'cancelExport',
      'operatorStatus', 'getRecord', 'replHello', 'replPull', 'listJournalHolds', 'cancelJournalHold',
      'readLog', 'readAudit', 'serverMetrics',
    ] as const) {
      expect(typeof publicEntry[name], name).toBe('function');
    }
    for (const name of ['ConnectionLostError', 'ShamirServerError', 'ShamirAbortError', 'isOutcomeUnknown'] as const) {
      expect(typeof publicEntry[name], name).toBe('function');
    }
  });

  it('exports canonicalBatchOp for special cases', () => {
    expect(publicEntry.canonicalBatchOp).toBe(canonicalBatchOp);
    expect(typeof publicEntry.canonicalDbRequest).toBe('function');
  });
});
