/**
 * What a refused request may have left. A batch that is not transactional
 * commits each operation on its own and answers one error for all, and an
 * administrative operation has steps: where the code does not prove that nothing
 * was stored, the refusal is unknown and not retryable. The same rule in Rust is
 * tested in `shamir-query-named` (`outcome_tests.rs`, `admin_tests.rs`).
 */

import { readFileSync } from 'node:fs';
import { describe, it, expect, afterEach } from 'vitest';
import type { FakeClientOptions, FakeClientSession } from '../../../../__tests__/connection/session-wire/session-peer.js';
import { isOutcomeUnknown, RestHttpError, ShamirDbError } from '../../../support/errors.js';
import { createNumericExecutor } from '../../../support/dictionary/numeric/executor.js';
import { encodeDbResponse } from '../../../support/wire-dict/root/response.js';
import { createDb, createTable, renameIndex, renameTable } from '../../../builders/ddl/index.js';
import { filter } from '../../../builders/read/filter.js';
import { Query } from '../../../builders/read/query.js';
import { subscribe, unsubscribeOp } from '../../../builders/stream/subscribe.js';
import { Batch } from '../../../builders/write/batch.js';
import { SPENT_REQUESTS, refusedRequest } from '../../api/repeatable.js';
import { batchReply, INC, openSession, reply, request, soleOp } from './harness.js';

const OUTCOME_RULES = new URL(
  '../../../../../../../../docs/guide-docs/client-server-protocol-spec/request_outcome_rules.json',
  import.meta.url,
);

type OutcomeRule = {
  readonly name: string;
  readonly request_kind: string;
  readonly request: Record<string, unknown>;
  readonly code: string;
  readonly names_operation: boolean;
  readonly outcome: 'not_applied' | 'unknown';
};

const outcomeRules = (JSON.parse(readFileSync(OUTCOME_RULES, 'utf8')) as { cases: OutcomeRule[] }).cases;

const open: FakeClientSession[] = [];
afterEach(async () => {
  while (open.length > 0) await open.pop()!.client.close().catch(() => undefined);
});

const failureOf = (p: Promise<unknown>): Promise<any> => p.then(() => undefined, (e: unknown) => e);

const two = () => Batch.create().add('d', createDb('shop')).add('r', renameTable('a', 'b')).build();
const one = () => Batch.create().add('r', renameIndex('items', 'a', 'b')).build();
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

describe('shared refused-request decisions', () => {
  it('refuses requests in the spent list without retry', () => {
    for (const op of SPENT_REQUESTS) {
      const error = refusedRequest(new ShamirDbError('server_busy', ''), { op }, {}) as ShamirDbError;
      expect(error.unknownOutcome, op).toBe(false);
      expect(error.retryable, op).toBe(false);
      expect(error.clientAction, op).toBeUndefined();
    }
  });

  it('matches each committed request kind, code and outcome', () => {
    for (const rule of outcomeRules) {
      expect(rule.request.op, rule.name).toBe(rule.request_kind);
      const reply = rule.names_operation ? { op_trace: [0] } : {};
      const error = refusedRequest(new ShamirDbError(rule.code, ''), rule.request, reply);
      expect(isOutcomeUnknown(error), rule.name).toBe(rule.outcome === 'unknown');
      if (SPENT_REQUESTS.has(rule.request_kind)) expect((error as ShamirDbError).retryable, rule.name).toBe(false);
    }
  });
});

describe('a refused request outside a batch', () => {
  it('marks writes only for the same after-operations faults as a lost write', () => {
    for (const code of ['result_too_large', 'cancelled', 'wal_durability', 'schema_migration_in_doubt']) {
      const error = refusedRequest(new ShamirDbError(code, code), { op: 'tx_commit' }, {});
      expect(isOutcomeUnknown(error), code).toBe(true);
      const outcome = error as ShamirDbError & { unknownOutcome?: boolean };
      expect(outcome.unknownOutcome, code).toBe(true);
      expect(outcome.retryable, code).toBe(false);
    }

    const read = refusedRequest(new ShamirDbError('result_too_large', 'read'), { op: 'ping' }, {});
    expect(isOutcomeUnknown(read)).toBe(false);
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

  it('lets the request decide what an unknown code leaves open', () => {
    const refused = (op: string): ShamirDbError =>
      refusedRequest(new ShamirDbError('unknown_fault(65535)', 'unknown'), { op }, {}) as ShamirDbError;
    for (const [op, unknown] of [['ping', false], ['tx_commit', true]] as const) {
      expect(isOutcomeUnknown(refused(op)), op).toBe(unknown);
      expect(refused(op).retryable, op).toBe(false);
    }
  });

  it('keeps the legacy unmarked non-call dictionary refusal not applied', async () => {
    expect(isOutcomeUnknown(await refusedWith(two(), 'dictionary_mismatch'))).toBe(false);
    expect(isOutcomeUnknown(await refusal(two(), { kind: 'error', code: 'dictionary_mismatch', repo: 0 }))).toBe(false);
    for (const code of ['read_only_replica', 'permission_denied', 'hmac_mismatch']) {
      expect(isOutcomeUnknown(await refusedWith(two(), code)), code).toBe(false);
    }
    const scope = { kind: 'error', code: 'unknown_repo_scope' };
    expect(isOutcomeUnknown(await refusal(two(), scope))).toBe(true);
    expect(isOutcomeUnknown(await refusal(two(), { ...scope, op_trace: [0] }))).toBe(false);
  });

  it('of one operation or one transaction stays all or nothing', async () => {
    // A backup runs: the operation did not begin.
    const conflict = await refusedWith(one(), 'tx_conflict');
    expect(isOutcomeUnknown(conflict)).toBe(false);
    expect(conflict.retryable).toBe(true);
    expect((await refusedWith(one(), 'server_busy')).clientAction).toBe('retry_with_backoff');
    expect(isOutcomeUnknown(await refusedWith(staged(), 'tx_conflict'))).toBe(false);
    // Given after the operation ran, and by the durability step behind it.
    for (const code of ['result_too_large', 'cancelled', 'wal_durability', 'wal_requires_reopen', 'internal']) {
      expect(isOutcomeUnknown(await refusedWith(one(), code)), code).toBe(true);
      expect(isOutcomeUnknown(await refusedWith({ ...one(), transactional: true }, code)), code).toBe(true);
    }
  });

  it('of an administrative operation is known only for what is checked first', async () => {
    const create = () => Batch.create().add('t', createTable('notes')).build();
    for (const code of ['exists', 'access_denied', 'unsupported_operation', 'server_busy']) {
      expect((await refusedWith(create(), code)).unknownOutcome, code).toBe(false);
    }
    // The table can be there: its row was stored before the refusal.
    for (const code of ['invalid_request', 'internal', 'timeout', 'lock_timeout', 'validation']) {
      const error = await refusedWith(create(), code);
      expect(error.unknownOutcome, code).toBe(true);
      expect(error.retryable, code).toBe(false);
    }
    // Both indexes are there.
    expect((await refusedWith(one(), 'rename_index_failed')).unknownOutcome).toBe(true);
  });

  it('with subscriptions beside a write is unknown when they do not start', async () => {
    const beside = () => ({
      ...Batch.create().add('u', unsubscribeOp(1)).add('s', subscribe({ table: 'items' })).build(),
      transactional: true,
    });
    for (const code of ['unknown_table', 'server_busy', 'result_too_large']) {
      const error = await refusedWith(beside(), code);
      expect(error.unknownOutcome, code).toBe(true);
      expect(error.retryable, code).toBe(false);
    }
    expect((await refusedWith(beside(), 'unique_violation')).unknownOutcome).toBe(false);
    // Without a write a refusal ends what it began.
    const alone = Batch.create().add('s', subscribe({ table: 'items' })).build();
    for (const code of ['unknown_table', 'internal', 'cancelled']) {
      expect((await refusedWith(alone, code)).unknownOutcome, code).toBe(false);
    }
  });

  it('of one transaction after its deadline left nothing: the commit comes last', async () => {
    for (const code of ['timeout', 'schema_migration_in_doubt', 'validation']) {
      expect(isOutcomeUnknown(await refusedWith(staged(), code)), code).toBe(false);
      expect(isOutcomeUnknown(await refusedWith(two(), code)), code).toBe(true);
    }
  });

  it('that only reads left nothing, whatever the code', async () => {
    const read = { id: 1, queries: { r: { list: 'databases' } } };
    for (const code of ['internal', 'timeout']) {
      expect(isOutcomeUnknown(await refusedWith(read, code)), code).toBe(false);
    }
    expect((await refusedWith(read, 'lock_timeout')).retryable).toBe(true);
    // A code of a newer server.
    const newer = (batch: object): boolean => isOutcomeUnknown(
      refusedRequest(new ShamirDbError('unknown_fault(9999)', ''), { op: 'execute', batch }, {}),
    );
    expect(newer(read)).toBe(false);
    expect(newer(staged())).toBe(true);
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
    // Nothing of it is stored before a commit that did not come.
    for (const code of ['tx_conflict', 'cancelled', 'result_too_large', 'wal_durability', 'schema_migration_in_doubt']) {
      expect(isOutcomeUnknown(await txRefused(staged(), code)), code).toBe(false);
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
    expect(isOutcomeUnknown(await refusedWith(nested, 'unknown_db'))).toBe(false);
    expect(isOutcomeUnknown(await refusedWith(call, 'unknown_db'))).toBe(true);
    expect(isOutcomeUnknown(await refusedWith(call, 'dictionary_mismatch'))).toBe(true);
    expect(isOutcomeUnknown(await refusedWith(call, 'invalid_request'))).toBe(true);
  });

  it('marks raw commit refusals unknown by code alone', () => {
    const judged = (code: string): boolean | undefined =>
      (refusedRequest(new ShamirDbError(code, ''), { op: 'tx_commit' }, {}) as ShamirDbError).unknownOutcome;
    for (const code of ['tx_not_found', 'tx_wrong_db', 'access_denied', 'timeout']) {
      expect(judged(code), code).toBe(true);
    }
    expect(judged('tx_rollback_only')).toBe(false);
  });

  it('classifies a marked outer dictionary refusal as not applied', () => {
    const batch = { id: 1, queries: { c: { call: 'f', repo: 'main', params: [] } } };
    const error = refusedRequest(
      new ShamirDbError('dictionary_mismatch', ''),
      { op: 'execute', batch },
      { repo: 0 },
    ) as ShamirDbError;
    expect(error.repo).toBe(0);
    expect(isOutcomeUnknown(error)).toBe(false);
  });

  it('retries a marked outer WireFault.repo fence once, even for a call', async () => {
    const s = await openSession();
    open.push(s);
    const call = s.client.execute('app', {
      id: 1,
      queries: {
        c: { call: 'f', repo: 'main', params: [] },
        r: Query.from('items').where(filter.eq('qty', 1)).build(),
      },
    });

    const first = await request(s);
    expect(first['op']).toBe('execute');
    const firstScopes = (first['batch'] as { scopes: [string, Uint8Array][] }).scopes;
    expect(firstScopes).toHaveLength(1);
    expect(firstScopes[0]?.[0]).toBe('main');
    expect(firstScopes[0]?.[1]).toEqual(INC);
    reply(s, { kind: 'error', code: 'dictionary_mismatch', repo: 0 });

    const dump = await request(s, 2);
    expect(soleOp(dump)['variant']).toBe('interner_dump');
    const refreshed = new Uint8Array(16).fill(0x22);
    reply(s, batchReply({ typedReply: 21, '0': 60, '1': refreshed, '2': 2n,
      '3': [[1n, 'name'], [2n, 'qty']] }), 2);

    const retry = await request(s, 3);
    expect(retry['op']).toBe('execute');
    const retryScopes = (retry['batch'] as { scopes: [string, Uint8Array][] }).scopes;
    expect(retryScopes).toHaveLength(1);
    expect(retryScopes[0]?.[0]).toBe('main');
    expect(retryScopes[0]?.[1]).toEqual(refreshed);
    reply(s, { kind: 'batch', response: { id: 1, results: {}, execution_plan: [], execution_time_us: 0 } }, 3);
    const result = await call;
    expect(result.results).toEqual({});
    expect(s.requestFrames()).toHaveLength(3);
  });

  it('leaves an unmarked outer dictionary refusal unknown and does not retry a call', async () => {
    const s = await openSession();
    open.push(s);
    const call = s.client.execute('app', {
      id: 1,
      queries: { c: { call: 'f', repo: 'main', params: [] } },
    });
    await request(s);
    reply(s, { kind: 'error', code: 'dictionary_mismatch' });
    const error = await failureOf(call);
    expect(error).toBeInstanceOf(ShamirDbError);
    expect(isOutcomeUnknown(error)).toBe(true);
    expect(error.retryable).toBe(false);
    expect(s.requestFrames()).toHaveLength(1);
  });

  it('marks an inner function dictionary refusal unknown and does not retry', async () => {
    const s = await openSession();
    open.push(s);
    const call = s.client.execute('app', {
      id: 1,
      queries: { c: { call: 'f', repo: 'main', params: [] } },
    });
    await request(s);
    reply(s, { kind: 'error', code: 'invalid_request' });
    const error = await failureOf(call);
    expect(error).toBeInstanceOf(ShamirDbError);
    expect(isOutcomeUnknown(error)).toBe(true);
    expect(error.retryable).toBe(false);
    expect(s.requestFrames()).toHaveLength(1);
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
