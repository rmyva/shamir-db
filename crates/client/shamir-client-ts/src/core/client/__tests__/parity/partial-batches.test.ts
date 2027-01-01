/**
 * A batch that is not transactional commits each operation on its own and
 * answers one error for all: such a refusal is unknown and not retryable.
 */

import { describe, it, expect, afterEach } from 'vitest';
import type { FakeClientOptions, FakeClientSession } from '../../../../__tests__/connection/session-wire/session-peer.js';
import { refusedRequest } from '../../api/repeatable.js';
import { isOutcomeUnknown, RestHttpError, ShamirDbError } from '../../../support/errors.js';
import { createNumericExecutor } from '../../../support/dictionary/numeric/executor.js';
import { encodeDbResponse } from '../../../support/wire-dict/root/response.js';
import { createDb, renameTable } from '../../../builders/ddl/index.js';
import { unsubscribeOp } from '../../../builders/stream/subscribe.js';
import { Batch } from '../../../builders/write/batch.js';
import { openSession, reply, request } from './harness.js';

const open: FakeClientSession[] = [];
afterEach(async () => {
  while (open.length > 0) await open.pop()!.client.close().catch(() => undefined);
});

const failureOf = (p: Promise<unknown>): Promise<any> => p.then(() => undefined, (e: unknown) => e);

const two = () => Batch.create().add('d', createDb('shop')).add('r', renameTable('a', 'b')).build();
const one = () => Batch.create().add('r', renameTable('a', 'b')).build();
const staged = () => {
  const batch = Batch.create().add('a', unsubscribeOp(1)).add('b', unsubscribeOp(2));
  return { ...batch.build(), transactional: true };
};

/** The error of `batch` when the server refuses it with `response`. */
async function refusal(batch: object, response: Record<string, unknown>): Promise<any> {
  const executor = createNumericExecutor({
    execute: async () => encodeDbResponse(response as never),
  });
  return failureOf(executor.execute('app', batch));
}

const refusedWith = (batch: object, code: string) => refusal(batch, { kind: 'error', code });

describe('a refused request outside a batch', () => {
  it('marks writes only for the same after-operations faults as a lost write', () => {
    for (const code of ['result_too_large', 'cancelled', 'wal_durability', 'schema_migration_in_doubt']) {
      const error = refusedRequest(new ShamirDbError(code, code), { op: 'tx_commit' }, {});
      expect(isOutcomeUnknown(error), code).toBe(true);
      const outcome = error as ShamirDbError & { unknownOutcome?: boolean };
      expect(outcome.unknownOutcome, code).toBe(true);
      expect(outcome.retryable, code).toBe(false);
    }

    for (const code of ['unknown_table', 'permission_denied']) {
      const error = refusedRequest(new ShamirDbError(code, code), { op: 'tx_commit' }, {});
      expect(isOutcomeUnknown(error), code).toBe(false);
    }

    const error = await refusedWith(two(), 'unknown_fault(65535)');
    expect(isOutcomeUnknown(error)).toBe(true);
    expect(error.retryable).toBe(false);
    const readError = await refusedWith(one(), 'unknown_fault(65535)');
    expect(isOutcomeUnknown(readError)).toBe(false);
    expect(readError.retryable).toBe(false);
  });
});

describe('a refused batch', () => {
  it('that applies operation by operation is unknown, not retryable', async () => {
    for (const code of ['tx_conflict', 'lock_timeout', 'access_denied', 'unknown_table']) {
      const error = await refusedWith(two(), code);
      expect(error).toBeInstanceOf(ShamirDbError);
      expect(isOutcomeUnknown(error), code).toBe(true);
      expect(error.retryable, code).toBe(false);
      expect(error.clientAction === 'retry_with_backoff', code).toBe(false);
    }
  });

  it('unknown-code is not retryable; request classification decides unknown outcome', async () => {
    const repeatedRead = refusedRequest(new ShamirDbError('unknown_fault(65535)', 'unknown'), { op: 'ping' }, {});
    expect(repeatedRead.retryable).toBe(false);
    expect(isOutcomeUnknown(repeatedRead)).toBe(false);
    const write = refusedRequest(new ShamirDbError('unknown_fault(65535)', 'unknown'), { op: 'tx_commit' }, {});
    expect(write.retryable).toBe(false);
    expect(isOutcomeUnknown(write)).toBe(true);
  });

  it('keeps a code given only before anything ran', async () => {
    for (const code of ['dictionary_mismatch', 'read_only_replica', 'permission_denied', 'hmac_mismatch']) {
      expect(isOutcomeUnknown(await refusedWith(two(), code)), code).toBe(false);
    }
    const scope = { kind: 'error', code: 'unknown_repo_scope' };
    expect(isOutcomeUnknown(await refusal(two(), scope))).toBe(true);
    expect(isOutcomeUnknown(await refusal(two(), { ...scope, op_trace: [0] }))).toBe(false);
  });

  it('of one operation or one transaction stays all or nothing', async () => {
    const conflict = await refusedWith(one(), 'tx_conflict');
    expect(isOutcomeUnknown(conflict)).toBe(false);
    expect(conflict.retryable).toBe(true);
    expect((await refusedWith(one(), 'lock_timeout')).clientAction).toBe('retry_with_backoff');
    expect(isOutcomeUnknown(await refusedWith(staged(), 'tx_conflict'))).toBe(false);
    // Given after the operation ran, and by the durability step behind it.
    for (const code of ['result_too_large', 'cancelled', 'wal_durability', 'schema_migration_in_doubt']) {
      expect(isOutcomeUnknown(await refusedWith(one(), code)), code).toBe(true);
    }
  });

  it('with an administrative write does not trust schema_migration_in_progress', async () => {
    const code = 'schema_migration_in_progress';
    const admin = await refusedWith(two(), code);
    expect(isOutcomeUnknown(admin)).toBe(true);
    expect(admin.retryable).toBe(false);
    expect(isOutcomeUnknown(await refusedWith(staged(), code))).toBe(false);
    expect(isOutcomeUnknown(await refusedWith(one(), code))).toBe(false);
  });

  it('inside a transaction is partly applied only by administrative writes', async () => {
    const txRefused = async (batch: object, code: string): Promise<any> => {
      const executor = createNumericExecutor({
        execute: async () => new Uint8Array(),
        request: async () => encodeDbResponse({ kind: 'error', code } as never),
      });
      return failureOf(executor.txExecute('app', 7, batch));
    };
    for (const code of ['tx_conflict', 'cancelled', 'schema_migration_in_progress']) {
      const error = await txRefused(two(), code);
      expect(isOutcomeUnknown(error), code).toBe(true);
      expect(error.retryable, code).toBe(false);
    }
    expect(isOutcomeUnknown(await txRefused(two(), 'permission_denied'))).toBe(false);
    expect(isOutcomeUnknown(await txRefused(one(), 'tx_conflict'))).toBe(false);
    expect(isOutcomeUnknown(await txRefused(one(), 'result_too_large'))).toBe(true);
    for (const code of ['tx_conflict', 'cancelled']) {
      expect(isOutcomeUnknown(await txRefused(staged(), code)), code).toBe(false);
    }
    expect(isOutcomeUnknown(await txRefused(staged(), 'result_too_large'))).toBe(false);
    for (const code of ['wal_durability', 'schema_migration_in_doubt']) {
      expect(isOutcomeUnknown(await txRefused(staged(), code)), code).toBe(true);
    }
  });

  it('is read through loops, sub-batches and stored calls', async () => {
    const body = one();
    const loop = { id: 1, queries: { l: { for_each: body, over: [1], bind_row: 'row' } } };
    const call = { id: 1, queries: { c: { call: 'f', params: [] } } };
    const nested = { id: 1, queries: { n: { batch: body, bind: {} } } };
    for (const batch of [loop, call]) {
      expect(isOutcomeUnknown(await refusedWith(batch, 'tx_conflict'))).toBe(true);
    }
    expect(isOutcomeUnknown(await refusedWith(nested, 'tx_conflict'))).toBe(false);
  });

  it('is marked the same over the session', async () => {
    const s = await openSession();
    open.push(s);
    const refused = failureOf(s.client.execute('app', two()));
    await request(s);
    reply(s, { kind: 'error', code: 'tx_conflict' });
    const error = await refused;
    expect(isOutcomeUnknown(error)).toBe(true);
    expect(error.retryable).toBe(false);
  });
});

/** The failure of a write over REST when the listener's side answers `status`. */
async function restStatus(status: number, pinned: boolean): Promise<any> {
  const fetch = async () => ({ status, arrayBuffer: async () => new ArrayBuffer(0) });
  const overrides: FakeClientOptions = pinned ? { platformOverrides: { restFetch: () => fetch } } : {};
  const s = await openSession(overrides);
  open.push(s);
  const opening = s.client.openRestSession('localhost:8443', pinned ? {} : { fetch });
  await request(s);
  reply(s, {
    kind: 'rest_session_opened',
    handle: new Uint8Array(32).fill(2),
    generation: 0,
    generation_nonce: new Uint8Array(32).fill(3),
    certificate_sha256: new Uint8Array(32).fill(4),
    expires_at_ns: 5,
    query_version_min: 2,
    query_version_max: 7,
  });
  const failed = failureOf((await opening).execute('app', one()));
  await request(s, 2);
  reply(s, { kind: 'rest_nonces_issued', nonces: new Uint8Array(32).fill(1), ttl_ms: 30_000 }, 2);
  return failed;
}

describe('a transient REST status', () => {
  it('of anything but the pinned server leaves a write unknown', async () => {
    for (const status of [408, 429, 503]) {
      const proxied = await restStatus(status, false);
      expect(proxied).toBeInstanceOf(RestHttpError);
      expect(isOutcomeUnknown(proxied), String(status)).toBe(true);
      expect(proxied.retryable).toBe(false);
      const own = await restStatus(status, true);
      expect(isOutcomeUnknown(own), String(status)).toBe(false);
      expect(own.retryable).toBe(true);
    }
  });
});
