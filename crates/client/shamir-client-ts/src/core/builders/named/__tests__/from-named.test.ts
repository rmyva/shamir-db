/** `fromNamedReply`: the values, the refusals and what is no reply at all. The JSON is the subject. */

import { describe, expect, it } from 'vitest';
import { isOutcomeUnknown, ShamirDbError } from '../../../support/errors.js';
import { VisibilityError } from '../../../visibility/errors.js';
import type { FieldRuleDto } from '../../../types/schema/ddl.js';
import { migrationFloat as float } from '../../admin/schema-migration/model/float.js';
import { setTableSchema } from '../../ddl/index.js';
import { isExpression } from '../../read/expression.js';
import { Query } from '../../read/query.js';
import { filter } from '../../read/filter.js';
import { Batch } from '../../write/batch.js';
import { call } from '../../write/call.js';
import { changesSince } from '../../ddl/ddl-misc.js';
import { insert, update } from '../../write/write.js';
import type { NamedSubscribeGrant } from '../../../types/stream/subscribe.js';
import { fromNamedReply, NamedFormError, toNamedRequest } from '../index.js';

/** What `reply` throws. */
function thrownBy(reply: unknown, request?: Parameters<typeof fromNamedReply>[1]): unknown {
  try {
    fromNamedReply(reply, request);
  } catch (error) {
    return error;
  }
  throw new Error('nothing was thrown');
}

function refusalOf(reply: object): ShamirDbError {
  const error = thrownBy(reply);
  expect(error).toBeInstanceOf(ShamirDbError);
  return error as ShamirDbError;
}

/** A batch reply with the records of the operation `all`. */
const batchOf = (...records: unknown[]): object => ({
  kind: 'batch',
  response: {
    id: 1,
    results: { all: { records } },
    execution_plan: [['all']],
    execution_time_us: 80,
  },
});

function recordsOf(reply: unknown): unknown[] {
  const typed = fromNamedReply(reply);
  if (typed.kind !== 'batch') throw new Error(`a batch was expected, not ${typed.kind}`);
  return typed.response.results['all']!.records;
}

/** A committed transaction as the server writes it, and with the types of the client. */
const transaction = {
  tx_id: 1,
  status: 'committed',
  snapshot_version: 41,
  commit_version: 42,
  materialized: true,
  visibility: { state: 'pending', visible_through: 41, blocking_version: 42, reason: 'timeout' },
};
const settled = {
  tx_id: 1n,
  status: 'committed',
  snapshot_version: 41n,
  commit_version: 42n,
  materialized: true,
  visibility: { state: 'pending', visible_through: 41n, blocking_version: 42n, reason: 'timeout' },
};

describe('a reply', () => {
  const json = {
    _id: '8C2kCzsB2fJy9MiZos1mS',
    age: 37,
    created_at: { $i64: '1700000000000000001' },
    total: { $u64: '18446744073709551615' },
    score: { $f64: '5' },
    ratio: { $f64: '-0' },
    share: 0.25,
    body: { $bin: '-_8' },
    tags: ['a', null, [{ $i64: '-9007199254740993' }]],
    address: { $map: { $i64: 1 } },
    note: { $map: { $query: 'adults', path: '[0].name' } },
    plain: { $i64: 'x', id: 1 },
  };
  const values = {
    _id: '8C2kCzsB2fJy9MiZos1mS',
    age: 37,
    created_at: 1700000000000000001n,
    total: 18446744073709551615n,
    score: 5,
    ratio: -0,
    share: 0.25,
    body: new Uint8Array([251, 255]),
    tags: ['a', null, [-9007199254740993n]],
    address: { $i64: 1 },
    note: { $query: 'adults', path: '[0].name' },
    plain: { $i64: 'x', id: 1 },
  };

  it('has the values of the client, from the text and from the parsed object', () => {
    expect(recordsOf(batchOf(json))).toEqual([values]);
    expect(recordsOf(JSON.stringify(batchOf(json)))).toEqual([values]);
  });

  it('cannot smuggle an expression or a prototype into data', () => {
    const [record] = recordsOf('{"kind":"batch","response":{"id":1,"results":{"all":{"records":'
      + '[{"note":{"$map":{"$fn":"NOW"}},"__proto__":{"admin":true}}]}},"execution_plan":[],"execution_time_us":1}}',
    ) as Record<string, unknown>[];
    expect(isExpression(record!['note'] as object)).toBe(false);
    expect(Object.getPrototypeOf(record)).toBe(Object.prototype);
    expect('admin' in record!).toBe(false);
    expect(Object.keys(record!)).toEqual(['note', '__proto__']);
  });

  it('gives a row that can be written back', () => {
    const [row] = recordsOf(batchOf(json)) as Record<string, never>[];
    const { _id, ...fields } = row!;
    expect(_id).toBe(json._id);
    const { _id: _, score: __, ratio: ___, ...unchanged } = json;
    // A whole float is an integer in JavaScript: the documented loss.
    expect(toNamedRequest(update('users').set(fields), { db: 'app' }))
      .toMatchObject({ batch: { queries: { _: { set: { ...unchanged, score: 5, ratio: 0 } } } } });
  });

  it('normalizes changes-since lineage and keeps the history epoch lossless', () => {
    const reply = {
      kind: 'batch',
      response: {
        id: 1,
        results: {
          changes: { records: [{
            typedReply: 4,
            changes_since: 3,
            events: [],
            gap_at: null,
            visible_through: null,
            lineage_id: '00112233445566778899aabbccddeeff',
            history_epoch: 9007199254740993n,
          }] },
        },
        execution_plan: [['changes']],
        execution_time_us: 1,
      },
    };
    const request = toNamedRequest(Batch.create().add('@changes', changesSince(3)), { db: 'app' });
    const normalized = fromNamedReply(reply, request) as { response: { results: Record<string, { records: unknown[] }> } };
    expect(normalized.response.results['changes']!.records[0]).toEqual({
      typedReply: 4,
      changes_since: 3,
      events: [],
      gap_at: null,
      visible_through: null,
      lineage_id: '00112233445566778899aabbccddeeff',
      history_epoch: 9007199254740993n,
    });
    const legacy = fromNamedReply({
      kind: 'batch',
      response: {
        id: 1,
        results: { changes: { records: [{ typedReply: 4, changes_since: 3, events: [], gap_at: null }] } },
        execution_plan: [['changes']],
        execution_time_us: 1,
      },
    }, request) as { response: { results: Record<string, { records: Record<string, unknown>[] }> } };
    expect(legacy.response.results['changes']!.records[0]).not.toHaveProperty('lineage_id');
    expect(legacy.response.results['changes']!.records[0]).not.toHaveProperty('history_epoch');
    const legacyWithInvalidIdentity = thrownBy({
      kind: 'batch',
      response: {
        id: 1,
        results: { changes: { records: [{ typedReply: 4, changes_since: 3, events: [], lineage_id: 'lineage' }] } },
        execution_plan: [['changes']],
        execution_time_us: 1,
      },
    }, request);
    expect(legacyWithInvalidIdentity).toBeInstanceOf(NamedFormError);
  });

  it('normalizes a nested changes-since result under an aliased sub-batch', () => {
    const request = toNamedRequest(Batch.create().subBatch('@outer',
      Batch.create().add('@changes', changesSince(3))), { db: 'app' });
    const identity = {
      typedReply: 4,
      changes_since: 3,
      events: [],
      gap_at: null,
      visible_through: null,
      lineage_id: '00112233445566778899aabbccddeeff',
      history_epoch: 9,
    };
    const reply = {
      kind: 'batch',
      response: {
        id: 1,
        results: { outer: { records: [], value: { changes: { records: [identity] } } } },
        execution_plan: [['outer']],
        execution_time_us: 1,
      },
    };
    expect(fromNamedReply(reply, request)).toMatchObject({
      response: {
        results: { outer: { value: { changes: { records: [{ ...identity, history_epoch: 9n }] } } } },
      },
    });
  });

  it('does not normalize a colliding ordinary row without its originating request', () => {
    const row = { typedReply: 4, lineage_id: 'not-a-lineage', history_epoch: 'not-a-position' };
    const reply = {
      kind: 'batch',
      response: {
        id: 1,
        results: { rows: { records: [row] } },
        execution_plan: [['rows']],
        execution_time_us: 1,
      },
    };
    expect(fromNamedReply(reply)).toMatchObject({
      response: { results: { rows: { records: [row] } } },
    });
    const request = toNamedRequest(Batch.create().add('rows', Query.from('users')), { db: 'app' });
    expect(fromNamedReply(reply, request)).toMatchObject({
      response: { results: { rows: { records: [row] } } },
    });
  });

  it('projects optional identity fields from named grants and keeps epochs exact', () => {
    const request = toNamedRequest(Batch.create().subscribe('s', { table: 'events' }), { db: 'app' });
    const result = fromNamedReply({
      kind: 'batch',
      response: {
        id: 1,
        results: {
          s: { records: [], value: {
            subscriptionGrant: true,
            sources_count: 1,
            sub: 7,
            lineage_id: '12121212121212121212121212121212',
            history_epoch: 9007199254740993n,
          } },
        },
        execution_plan: [['s']],
        execution_time_us: 1,
      },
    }, request) as { response: { results: Record<string, { value: NamedSubscribeGrant }> } };
    const value = result.response.results['s']!.value;
    expect(value).toEqual({
      subscriptionGrant: true,
      sourcesCount: 1,
      sub: 7,
      lineage_id: '12121212121212121212121212121212',
      history_epoch: 9007199254740993n,
    });
    expect((value as unknown as Record<symbol, unknown>)[Symbol.for('shamir.bigintMembers')])
      .toEqual(['history_epoch']);
  });

  it('has one type for every position, small ones too', () => {
    expect(fromNamedReply({ kind: 'tx_committed', transaction })).toEqual({
      kind: 'tx_committed', transaction: settled,
    });
    expect(fromNamedReply({ kind: 'tx_opened', tx_handle: 9, snapshot_version: 10, isolation: 'snapshot' }))
      .toEqual({ kind: 'tx_opened', tx_handle: 9, snapshot_version: 10n, isolation: 'snapshot' });
    expect(fromNamedReply({ kind: 'visibility_observed', version: 7, visibility: { state: 'visible' } }))
      .toEqual({ kind: 'visibility_observed', version: 7n, visibility: { state: 'visible' } });
    const reply = batchOf() as { response: { results: Record<string, unknown> } };
    reply.response.results['all'] = { records: [], receipt: transaction };
    expect(fromNamedReply({ ...reply, response: { ...reply.response, transaction } })).toMatchObject({
      response: { results: { all: { receipt: settled } }, transaction: settled },
    });
  });

  it('preserves a lossless optional lifetime and a zero idle timeout as bigints', () => {
    expect(fromNamedReply({
      kind: 'tx_opened',
      tx_handle: 9,
      snapshot_version: 10,
      isolation: 'snapshot',
      idle_timeout_secs: 0,
      lifetime_secs: 9007199254740993n,
    })).toEqual({
      kind: 'tx_opened',
      tx_handle: 9,
      snapshot_version: 10n,
      isolation: 'snapshot',
      idle_timeout_secs: 0n,
      lifetime_secs: 9007199254740993n,
    });
  });

  it('keeps a missing tx_opened timing pair omitted for an old server', () => {
    expect(fromNamedReply({ kind: 'tx_opened', tx_handle: 9, snapshot_version: 10, isolation: 'snapshot' }))
      .toEqual({ kind: 'tx_opened', tx_handle: 9, snapshot_version: 10n, isolation: 'snapshot' });
    expect(fromNamedReply({
      kind: 'tx_opened', tx_handle: 9, snapshot_version: 10, isolation: 'snapshot',
      idle_timeout_secs: null, lifetime_secs: null,
    })).toEqual({ kind: 'tx_opened', tx_handle: 9, snapshot_version: 10n, isolation: 'snapshot' });
  });

  it('has it in nested bodies, too, when the request is given', () => {
    const add = () => Batch.create().add('add', insert('users', { age: filter.param('age') }));
    const request = toNamedRequest(Batch.create()
      .subBatch('inner', Batch.create().subBatch('again', add(), { bind: { age: 1 } }))
      .forEach('loop', [1, 2], 'age', add())
      .add('called', call('f')), { db: 'app' });
    const written = (receipt: object) => ({ add: { records: [], receipt } });
    // A function may return what looks like a result.
    const returned = { add: { receipt: { commit_version: 42 } } };
    const reply = {
      kind: 'batch',
      response: {
        id: 1,
        results: {
          inner: { records: [], value: { again: { records: [], value: written(transaction) } } },
          loop: { records: [], value: [written(transaction), written(transaction)] },
          called: { records: [], value: returned },
        },
        execution_plan: [['inner', 'loop', 'called']],
        execution_time_us: 80,
      },
    };
    expect(fromNamedReply(reply, request)).toEqual({
      kind: 'batch',
      response: {
        ...reply.response,
        results: {
          inner: { records: [], value: { again: { records: [], value: written(settled) } } },
          loop: { records: [], value: [written(settled), written(settled)] },
          called: { records: [], value: returned },
        },
      },
    });
    // Without it nobody can tell a nested body from a value.
    expect(fromNamedReply(reply)).toEqual(reply);
  });

  it('finds a nested body whose alias has a leading "@"', () => {
    const inner = Batch.create().add('add', insert('users', { age: 1 }));
    const request = toNamedRequest(Batch.create().subBatch('@inner', inner), { db: 'app' });
    const reply = batchOf() as { response: object };
    const results = (receipt: object) => ({ inner: { records: [], value: { add: { records: [], receipt } } } });
    expect(fromNamedReply({ ...reply, response: { ...reply.response, results: results(transaction) } }, request))
      .toMatchObject({ response: { results: results(settled) } });
  });

  it('of login keys and activity has the types of the client', () => {
    const key = {
      kid: 'k-1',
      algorithm: 'ed25519',
      public_key: { $bin: 'AQI' },
      fingerprint: 'fp',
      label: 'laptop',
      created_at_ns: 1000,
      revoked_at_ns: null,
      credential_version: 4,
    };
    const view = { ...key, public_key: new Uint8Array([1, 2]), created_at_ns: 1000n, credential_version: 4n };
    expect(fromNamedReply({ kind: 'auth_keys_listed', keys: [key] })).toEqual({ kind: 'auth_keys_listed', keys: [view] });
    expect(fromNamedReply({ kind: 'auth_key_added', key })).toEqual({ kind: 'auth_key_added', key: view });
    expect(fromNamedReply({
      kind: 'activity_page',
      page: {
        rows: [{ kind: 'transaction', tx_handle: 1, session_handle: 2, user: 'ada', state: 'active', idle_ns: 3 }],
      },
    })).toEqual({
      kind: 'activity_page',
      page: {
        rows: [{ kind: 'transaction', tx_handle: 1n, session_handle: 2n, user: 'ada', state: 'active', idle_ns: 3n }],
      },
    });
  });

  it('of the log and the audit log has the types of the client', () => {
    const line = { level: 'warn', target: 'shamir_server', message: 'refused', truncated: false };
    const log = { kind: 'read_log', lost: 0, restarted: false, damaged_lines: 0, too_long_lines: 0, bytes_read: 0, truncated: true };
    expect(fromNamedReply({ ...log, records: [{ seq: 5, time_ns: { $i64: '1700000000000000001' }, ...line }], ring_id: 7 }))
      .toEqual({ ...log, records: [{ seq: 5n, time_ns: 1700000000000000001n, ...line }], ring_id: 7n });
    expect(fromNamedReply({ ...log, records: [{ offset: 9, ...line }] }))
      .toEqual({ ...log, records: [{ offset: 9n, ...line }] });

    const record = (details: unknown): object => ({
      seq: 1,
      time_ns: 2,
      event: 'alter_repo',
      session_id_prefix: { $bin: 'AQI' },
      details,
    });
    const reply = fromNamedReply({
      kind: 'read_audit',
      records: [record({ repo: 'main' }), record({ $map: { $fn: 1 } }), record({ $bin: '_w' })],
    });
    expect(reply).toMatchObject({
      records: [
        { seq: 1n, time_ns: 2n, session_id_prefix: new Uint8Array([1, 2]), details: { repo: 'main' } },
        { details: { $fn: 1 } },
        // No single value: the bytes as they are.
        { details: new Uint8Array([255]) },
      ],
    });
  });

  it('of a status has the limits of a repository as the client gives them', () => {
    const limits = {
      wal_retention_max_bytes: 4096, changelog_retention_max_age_secs: 60,
      changelog_retention_max_bytes: { $u64: '18446744073709551615' },
    };
    const reply = (effective: object, stored: object | null) => ({
      kind: 'status', status: { role: 'unknown', repositories: [{ db: 'app', repo: 'main', effective, stored }] },
    });
    expect(fromNamedReply(reply({ wal_commit: 'synced', ...limits }, limits))).toEqual(reply(
      {
        wal_commit: 'synced', wal_retention_max_bytes: 4096n, changelog_retention_max_age_secs: 60n,
        changelog_retention_max_bytes: 18446744073709551615n,
      },
      {
        wal_retention_max_bytes: 4096n, changelog_retention_max_age_secs: 60n,
        changelog_retention_max_bytes: 18446744073709551615n,
      },
    ));
    expect(fromNamedReply(reply({}, null))).toEqual(reply({}, null));
  });

  it('of a schema has the default as an expression that can be set again', () => {
    const [record] = recordsOf(batchOf({
      get_table_schema: 'users',
      schema: [{ path: ['created_at'], type: 'int', default: { $fn: { name: 'math/abs', args: [{ $ref: ['age'] }] } } }],
    })) as { schema: { default: { $fn: { args: object[] } } }[] }[];
    const { default: value } = record!.schema[0]!;
    expect(value).toEqual({ $fn: { name: 'math/abs', args: [{ $ref: ['age'] }] } });
    expect(isExpression(value)).toBe(true);
    expect(isExpression(value.$fn.args[0]!)).toBe(true);
  });

  it('of a schema keeps the whole floats of its rules, so each can be set again', () => {
    const rule = {
      path: ['score'], type: 'f64', min: { $f64: '0' }, max: 0.5, one_of: [{ $f64: '5' }, 5],
      default: { $fn: { name: 'math/abs', args: [{ $f64: '-2' }] } },
    };
    for (const op of ['get_table_schema', 'describe_table']) {
      const [record] = recordsOf(batchOf({ [op]: 'users', schema: [rule] })) as { schema: FieldRuleDto[] }[];
      const [read] = record!.schema;
      expect(read).toMatchObject({ min: float(0), max: 0.5, one_of: [float(5), 5] });
      expect(toNamedRequest(setTableSchema('users', [read!]), { db: 'app' }))
        .toMatchObject({ batch: { queries: { _: { schema: [rule] } } } });
    }
    // JavaScript has one number for the rows.
    expect(recordsOf(batchOf({ schema: [{ min: { $f64: '5' } }] }))).toEqual([{ schema: [{ min: 5 }] }]);
  });
});

describe('a refusal', () => {
  const refusal = {
    kind: 'error',
    code: 'validation',
    message: 'Validation failed',
    outcome: 'not_applied',
    retryable: false,
    details: [
      { code: 'type_mismatch', repo: 'main', path: ['address', 'zip'] },
      { code: 'too_long', repo: 'main', path: ['address', null], path_ids: [5, 300] },
    ],
    fault: { code: 'validation' },
  };

  it('retains an unknown numeric code without retrying the request', () => {
    const error = refusalOf({
      kind: 'error',
      code: 'unknown_fault(65535)',
      message: 'Unknown server fault',
      outcome: 'not_applied',
      retryable: true,
      fault: { code: 'unknown_fault(65535)' },
    });
    expect(error).toMatchObject({ code: 'unknown_fault(65535)', outcome: 'not_applied', retryable: false, unknownOutcome: false });
  });
  it('is an error with the names of the refused fields', () => {
    const error = refusalOf(refusal);
    expect(error).toMatchObject({
      name: 'ShamirDbError',
      code: 'validation',
      outcome: 'not_applied',
      retryable: false,
      unknownOutcome: false,
      detail: 'Validation failed: type_mismatch path=[address,zip]; too_long path=[address,]',
      faults: [
        { code: 'type_mismatch', fields: ['address', 'zip'] },
        { code: 'too_long', path: [5, 300] },
      ],
      reply: refusal,
    });
    expect(error.faults[1]).not.toHaveProperty('fields');
    expect(isOutcomeUnknown(error)).toBe(false);
  });

  it.each([
    // The code alone would say `false` for the first and `true` for the others.
    ['timeout', 'not_applied', true, false],
    ['server_busy', 'unknown', false, true],
    ['read_only_replica', 'not_applied', false, false],
    ['wal_retention_exceeded', 'applied', false, false],
  ])('%s, %s: is repeated only as the reply says', (code, outcome, retryable, isUnknown) => {
    const error = refusalOf({ kind: 'error', code, message: 'words', outcome, retryable, fault: { code } });
    expect(error).toMatchObject({ code, detail: 'words', outcome, retryable });
    expect(isOutcomeUnknown(error)).toBe(isUnknown);
    if (!retryable) expect(error.clientAction).not.toBe('retry_with_backoff');
  });

  it.each<[what: string, members: object]>([
    ['an outcome', { outcome: 'half_applied' }],
    ['a status of the transaction', { transaction: { tx_id: 3, status: 'half_aborted' } }],
    ['no status of the transaction', { transaction: { tx_id: 3 } }],
  ])('with %s of a newer server is unknown and not repeated', (_, members) => {
    let unknown = refusalOf({ ...refusal, code: 'server_busy', retryable: true, ...members });
    expect(unknown).toMatchObject({ outcome: 'unknown', unknownOutcome: true, retryable: false });
    expect(unknown.clientAction).toBeUndefined();
    expect(isOutcomeUnknown(unknown)).toBe(true);
  });

  it('keeps an unknown code neutral when request outcome is unknown', () => {
    const unknown = refusalOf({ ...refusal, code: 'unknown_fault(65535)', message: 'Unknown server fault; the request outcome is not stated', outcome: 'unknown' });
    expect(unknown).toMatchObject({ outcome: 'unknown', retryable: false, unknownOutcome: true });
    expect(isOutcomeUnknown(unknown)).toBe(true);
  });

  it('that was applied is not repeated, whatever it says', () => {
    expect(refusalOf({ ...refusal, outcome: 'applied', retryable: true })).toMatchObject({
      outcome: 'applied', unknownOutcome: false, retryable: false,
    });
  });

  it.each(['constructor', 'toString', '__proto__'])('with the code %s has no action of JavaScript', (code) => {
    expect(refusalOf({ ...refusal, code }).clientAction).toBeUndefined();
  });

  it('of a commit has the transaction', () => {
    const error = refusalOf({
      kind: 'error',
      code: 'tx_conflict',
      message: 'Transaction conflict',
      outcome: 'not_applied',
      retryable: false,
      fault: { code: 'tx_conflict' },
      transaction: { tx_id: 3, status: 'aborted', reason: 'tx_conflict', abort_code: 15 },
    });
    expect(error.transaction).toEqual({ tx_id: 3n, status: 'aborted', reason: 'tx_conflict', abort_code: 15 });
  });

  it('prints a whole float from a schema with its number primitive', () => {
    const number = float(5);
    expect(`${number}`).toBe('5');
    expect(Number(number)).toBe(5);
  });

  it('of a read about the past has its positions', () => {
    const error = refusalOf({
      kind: 'as_of_visibility_timeout',
      code: 'as_of_visibility_timeout',
      message: 'The version is not visible yet',
      outcome: 'not_applied',
      retryable: true,
      requested: 9,
      visible_through: 7,
      blocking_version: 8,
      fault: { code: 'as_of_visibility_timeout' },
    });
    expect(error).toBeInstanceOf(VisibilityError);
    expect(error).toMatchObject({
      requested: 9n, visible_through: 7n, blocking_version: 8n, retryable: true, outcome: 'not_applied',
    });
  });

  it('of the listener keeps the number of the request', () => {
    const error = refusalOf({
      kind: 'error',
      code: 'result_too_large',
      message: 'the request has run',
      outcome: 'applied',
      retryable: false,
      request_id: 12,
      fault: { code: 'result_too_large' },
    });
    expect(error.outcome).toBe('applied');
    expect(error.reply?.['request_id']).toBe(12);
  });
});

describe('what is no reply', () => {
  it.each<[what: string, reply: unknown, place: string]>([
    ['a text that is not JSON', '{"kind":', '$'],
    ['nothing', undefined, '$.kind'],
    ['a list', [], '$.kind'],
    ['an object without a kind', {}, '$.kind'],
    ['an unknown tag', batchOf({ n: { $i128: '5' } }), '$.response.results.all.records[0].n'],
    ['a tag with a number', batchOf({ n: { $i64: 5 } }), '$.response.results.all.records[0].n'],
    ['an integer beyond its tag', batchOf({ n: { $i64: '9223372036854775808' } }), '$.response.results.all.records[0].n'],
    ['bytes with padding', batchOf({ n: { $bin: 'AQ==' } }), '$.response.results.all.records[0].n'],
    ['a refusal without its reason', { kind: 'error', outcome: 'not_applied', retryable: false }, '$.code'],
    ['a refusal whose reason is a number', { kind: 'error', code: 6, outcome: 'not_applied' }, '$.code'],
    [
      'a commit that was none',
      { kind: 'tx_committed', transaction: { ...transaction, status: 'aborted' } },
      '$.transaction.status',
    ],
    [
      'a commit with a status of a newer server',
      { kind: 'tx_committed', transaction: { ...transaction, status: 'half_committed' } },
      '$.transaction.status',
    ],
    ['a commit without its transaction', { kind: 'tx_committed' }, '$.transaction.status'],
    [
      'a batch that was rolled back',
      { kind: 'batch', response: { id: 1, results: {}, transaction: { ...transaction, status: 'aborted' } } },
      '$.response.transaction.status',
    ],
    [
      'a receipt of no commit',
      { kind: 'batch', response: { id: 1, results: { all: { records: [], receipt: { tx_id: 1 } } } } },
      '$.response.results.all.receipt.status',
    ],
    ['a version that is no number', { kind: 'tx_opened', tx_handle: 1, snapshot_version: 'x', isolation: 's' }, '$'],
  ])('%s: the outcome of the request stays open', (_, reply, place) => {
    const error = thrownBy(reply);
    expect(error).toBeInstanceOf(NamedFormError);
    expect(error).toMatchObject({ code: 'named_form', place, retryable: false });
    expect(isOutcomeUnknown(error)).toBe(true);
  });
});
