/**
 * `toNamedRequest`: bodies, roots, exact values and the confirmation. The
 * corpus (`named-vectors/corpus.test.ts`) runs every request of the protocol
 * through it; here is what an application sees.
 */

import { describe, expect, it } from 'vitest';
import { readAudit, readLog } from '../../admin/activity/wire.js';
import { kickSessions, setSuperuser } from '../../admin/admin.js';
import {
  migrationDdl, migrationFloat, migrationFloat as float, schemaMigration,
} from '../../admin/schema-migration/model/index.js';
import { applicationSchemaPlan, schemaMigrationSubmission } from '../../admin/schema-migration/wire.js';
import {
  createFunction, createTable, dropFunction, dropTable, field, functionalIndex,
} from '../../ddl/index.js';
import { createCursor } from '../../read/cursor.js';
import { filter } from '../../read/filter.js';
import { Query } from '../../read/query.js';
import { select, selectExpr } from '../../read/select.js';
import { replHello } from '../../stream/replication.js';
import { Batch } from '../../write/batch.js';
import { call } from '../../write/call.js';
import { insert, update, upsert } from '../../write/write.js';
import type { WriteValue } from '../../../types/write/write.js';
import { dbRequest, offlineSigner, toNamedRequest, type BatchBody, type NamedBatchOptions } from '../index.js';

const VERSION = { query_version: 5 };
const app: NamedBatchOptions = { db: 'app' };

/** The one operation of the batch `body` becomes. */
function operation(body: BatchBody, options = app): unknown {
  const { batch } = toNamedRequest(body, options) as unknown as { batch: { queries: Record<string, unknown> } };
  return batch.queries['_'];
}

/** The JSON of `value` in a stored record. */
function stored(value: unknown): unknown {
  const named = operation(insert('users', { body: value as WriteValue })) as { values: { body: unknown }[] };
  return named.values[0]!.body;
}

/** The same in a changed record. */
function changed(value: unknown): unknown {
  return (operation(update('users').set({ body: value as WriteValue })) as { set: { body: unknown } }).set.body;
}

/** The JSON of `value` in a comparison. */
function compared(value: Parameters<typeof filter.eq>[1]): unknown {
  return (operation(Query.from('users').where(filter.eq('n', value))) as { where: { value: unknown } }).where.value;
}

describe('a body', () => {
  it('of a query becomes a batch with the alias _', () => {
    expect(toNamedRequest(Query.from('users').where(filter.gte('age', 18)).limit(10), app)).toEqual({
      op: 'execute',
      ...VERSION,
      db: 'app',
      batch: {
        id: 1,
        queries: {
          _: {
            from: 'users',
            where: { op: 'gte', field: ['age'], value: 18 },
            pagination: { mode: 'LimitOffset', offset: 0, limit: 10 },
          },
        },
      },
    });
  });

  it('may be a batch, a built batch, an update or an operation', () => {
    const batch = Batch.create('nightly').add('a', Query.from('users')).transactional();
    const named = {
      op: 'execute',
      ...VERSION,
      db: 'app',
      batch: { id: 'nightly', queries: { a: { from: 'users' } }, transactional: true },
    };
    expect(toNamedRequest(batch, app)).toEqual(named);
    expect(toNamedRequest(batch.build(), app)).toEqual(named);
    expect(operation(update('users').set({ age: 38 }))).toEqual({ update: 'users', set: { age: 38 } });
    expect(operation(insert('users', { age: 38 }))).toEqual({ insert_into: 'users', values: [{ age: 38 }] });
  });

  it('may ask the server about itself: its filters are texts, no names of fields', () => {
    const from_time_ns = 1_700_000_000_000_000_000n;
    expect(operation(readLog({ source: 'file', min_level: 'warn', substring: 'age', from_time_ns }))).toEqual({
      read_log: true, source: 'file', min_level: 'warn', substring: 'age', from_time_ns: { $i64: String(from_time_ns) },
    });
    // It destroys nothing, so there is nothing to confirm.
    expect(operation(readAudit({ user: 'ada', limit: 5 }), { ...app, confirm: true }))
      .toEqual({ read_audit: true, user: 'ada', limit: 5 });
  });

  it('is left as it was', () => {
    const body = { $fn: 'text' } as WriteValue;
    const batch = Batch.create().add('a', update('users').set({ body, total: 1n << 60n })).build();
    const before = structuredClone(batch);
    toNamedRequest(batch, { ...app, confirm: true });
    expect(batch).toEqual(before);
  });

  it('is plain JSON', () => {
    const named = toNamedRequest(insert('users', { body: [1n << 60n, -0, 1.5, null] }), app);
    expect(JSON.parse(JSON.stringify(named))).toEqual(named);
  });
});

describe('a request of its own', () => {
  it('comes from its builder', () => {
    expect(toNamedRequest(createCursor('app', Query.from('users'), 25))).toEqual({
      op: 'create_cursor', ...VERSION, db: 'app', query: { from: 'users' }, page_size: 25,
    });
    expect(toNamedRequest(dbRequest.ping())).toEqual({ op: 'ping' });
    expect(toNamedRequest(dbRequest.txBegin('app', 'main', 'serializable'))).toEqual({
      op: 'tx_begin', ...VERSION, db: 'app', repo: 'main', isolation: 'serializable',
    });
    expect(toNamedRequest(dbRequest.txExecute('app', (1n << 64n) - 1n, Query.from('users')))).toEqual({
      op: 'tx_execute',
      ...VERSION,
      db: 'app',
      tx_handle: { $u64: '18446744073709551615' },
      batch: { id: 1, queries: { _: { from: 'users' } } },
    });
    expect(toNamedRequest(dbRequest.txCommit('app', 7, { mode: 'bounded', timeout_ms: 250 }))).toEqual({
      op: 'tx_commit', ...VERSION, db: 'app', tx_handle: 7, visibility_wait: { mode: 'bounded', timeout_ms: 250 },
    });
    expect(toNamedRequest(dbRequest.txRollback('app', 7))).toEqual({ op: 'tx_rollback', db: 'app', tx_handle: 7 });
    expect(toNamedRequest(dbRequest.waitForVisibility('app', 'main', 9n, { mode: 'strict' }))).toEqual({
      op: 'wait_for_visibility', ...VERSION, db: 'app', repo: 'main', version: 9, visibility_wait: { mode: 'strict' },
    });
    expect(toNamedRequest(dbRequest.getDdlOpStatus('app', 'main', 'users', 'op-1'))).toEqual({
      op: 'get_ddl_op_status', db: 'app', repo: 'main', table: 'users', op_id: 'op-1',
    });
    expect(toNamedRequest(dbRequest.repl(replHello('node-1')))).toMatchObject({
      op: 'repl', variant: 'hello', node_id: 'node-1',
    });
  });

  it('gets the version of the query language when it is written out without', () => {
    expect(toNamedRequest({ op: 'tx_begin', db: 'app', repo: 'main' })).toEqual({
      op: 'tx_begin', ...VERSION, db: 'app', repo: 'main',
    });
    expect(toNamedRequest({ op: 'tx_rollback', db: 'app', tx_handle: 1 })).not.toHaveProperty('query_version');
  });
});

describe('a value', () => {
  it.each<[what: string, value: unknown, json: unknown]>([
    ['a small bigint', 5n, 5],
    ['an integer beyond 2^53', (1n << 53n) + 1n, { $i64: '9007199254740993' }],
    ['the least i64', -(1n << 63n), { $i64: '-9223372036854775808' }],
    ['an integer above i64', 1n << 63n, { $u64: '9223372036854775808' }],
    // JavaScript has one number: this is the documented loss.
    ['a whole float', 5.0, 5],
    ['a whole float given as one', float(5), { $f64: '5' }],
    ['a great float given as one', float(1e300), { $f64: '1e+300' }],
    // The client sends the integer 0: an `int` column takes it.
    ['the negative zero', -0, 0],
    ['the negative zero given as a float', float(-0), { $f64: '-0' }],
    ['a fraction', 0.1, 0.1],
    ['a fraction given as a float', float(0.1), 0.1],
    ['the text of a decimal', '0.10', '0.10'],
    ['bytes', new Uint8Array([251, 255]), { $bin: '-_8' }],
    ['a member left undefined', { age: undefined }, { age: null }],
    ['a map that looks like a tag', { $i64: '5' }, { $map: { $i64: '5' } }],
    ['a map of two such keys', { $i64: '5', id: 1 }, { $i64: '5', id: 1 }],
    ['an expression', filter.fn('NOW'), { $fn: 'NOW' }],
  ])('stored: %s', (_, value, json) => {
    expect(stored(value)).toEqual(json);
  });

  it('from outside with the key of an expression is stored as it is by an update', () => {
    expect(changed({ $fn: 'NOW', note: 1 })).toEqual({ $map: { $fn: 'NOW', note: 1 } });
    expect(changed([{ $ref: 'age' }])).toEqual([{ $map: { $ref: 'age' } }]);
    expect(changed(filter.fn('NOW'))).toEqual({ $fn: 'NOW' });
  });

  it('that is only compared may be beyond 64 bits', () => {
    expect(compared(1n << 64n)).toEqual({ $big: '18446744073709551616' });
    expect(compared(-(1n << 63n) - 1n)).toEqual({ $big: '-9223372036854775809' });
    expect(compared(filter.fn('strings/concat', [1n << 63n]))).toEqual({
      $fn: { name: 'strings/concat', args: [{ $u64: '9223372036854775808' }] },
    });
    const flag = filter.cond(filter.valueGt(1n << 63n, 1), 'yes', 'no');
    expect(stored(flag)).toEqual({
      $cond: {
        if: { op: 'value_compare', left: { $u64: '9223372036854775808' }, cmp: 'gt', right: 1 },
        then: 'yes',
        else: 'no',
      },
    });
  });

  it('that is compared or handed to a function is a float only when it is given as one', () => {
    expect(compared(-0)).toEqual(0);
    expect(compared(float(5))).toEqual({ $f64: '5' });
    expect(operation(call('f', [5, float(5), [float(-0)]]))).toMatchObject({ params: [5, { $f64: '5' }, [{ $f64: '-0' }]] });
  });

  it('of a vector is a float whatever it looks like', () => {
    expect(operation(Query.from('notes').where(filter.vectorSimilarity('embedding', [1, -0, 0.5, 2 ** 60], 3))))
      .toMatchObject({ where: { query: [1, { $f64: '-0' }, 0.5, { $f64: '1152921504606847000' }], k: 3 } });
  });

  it('a builder knows to be a float keeps its tag', () => {
    const bounded = migrationDdl.withBounds(field(['score']).f64().build(), {
      min: migrationFloat(-0), max: migrationFloat(2),
    });
    const rule = { ...bounded, one_of: [migrationFloat(2), 2] };
    const migration = schemaMigration('m1', 1, 'first', [migrationDdl.addSchemaRule('users', rule)]);
    const named = operation(applicationSchemaPlan(
      { database_identity: '8DfbjXLth7APvt3qQPgtf' },
      { ordinal: 0, checksum: Array<number>(32).fill(0) },
      [schemaMigrationSubmission(migration, new Uint8Array(32))],
    )) as { payload: { migrations: { operations: unknown[] }[] } };
    expect(named.payload.migrations[0]!.operations[0]).toMatchObject({
      operation: 'add_schema_rule',
      payload: { rule: { path: ['score'], min: { $f64: '-0' }, max: { $f64: '2' }, one_of: [{ $f64: '2' }, 2] } },
    });
  });

  it('of a constant column and of a bound is the integer 0 for -0, too', () => {
    expect(operation(Query.from('users').select([select.expr(selectExpr.literal(-0))])))
      .toMatchObject({ select: { items: [{ expr: { op: 'literal', value: 0 } }] } });
    expect(operation(createTable('users', { schema: [field(['n']).any().min(-0).max(0.5).build()] })))
      .toMatchObject({ schema: [{ min: 0, max: 0.5 }] });
  });

  it('of a page, a rule and a constant column is a float when it is given as one', () => {
    expect(operation(Query.from('users').orderByAsc('score').after([float(1e300)])))
      .toMatchObject({ pagination: { key: [{ $f64: '1e+300' }] } });
    const rule = field(['score']).f64().min(float(0)).max(float(0.5)).oneOf([float(5), 5]).build();
    expect(operation(createTable('users', { schema: [rule] })))
      .toMatchObject({ schema: [{ min: { $f64: '0' }, max: 0.5, one_of: [{ $f64: '5' }, 5] }] });
    expect(operation(Query.from('users').select([select.expr(selectExpr.literal(float(5)))])))
      .toMatchObject({ select: { items: [{ expr: { value: { $f64: '5' } } }] } });
    expect(operation(functionalIndex('by_n', 'users', ['n'], 'mod', { args: [float(5)] })))
      .toMatchObject({ functional_args: [{ $f64: '5' }] });
  });

  it('of a key looks for a record by null only when null is given', () => {
    expect(operation(upsert('users', { id: null, n: 1n << 63n }, { n: undefined as never }))).toEqual({
      set: 'users', key: { id: null, n: { $u64: '9223372036854775808' } }, value: { n: null },
    });
  });

  it('that is optional and left undefined is not sent', () => {
    const list = { ...Query.from('users').build(), with_version: undefined, where: undefined };
    expect(operation(list as BatchBody)).toEqual({ from: 'users' });
    expect(operation(call('f', undefined))).toEqual({ call: 'f', repo: 'main' });
  });
});

describe('a destructive operation', () => {
  const gone = () => dropTable(offlineSigner, 'app', 'main', 'old');

  it('is not confirmed by itself', () => {
    expect(operation(gone())).toEqual({ drop_table: 'old', repo: 'main' });
    expect(toNamedRequest(setSuperuser(offlineSigner, 'bob', true))).toEqual({
      op: 'set_superuser', user: 'bob', on: true,
    });
  });

  it('is confirmed by the option, at any depth', () => {
    const confirm = { ...app, confirm: true };
    expect(operation(gone(), confirm)).toMatchObject({ drop_table: 'old', hmac: 'confirm' });
    const nested = Batch.create().subBatch('inner', Batch.create()
      .add('gone', gone())
      .add('read', Query.from('users')));
    expect(toNamedRequest(nested, confirm)).toMatchObject({
      batch: {
        queries: {
          inner: { batch: { queries: { gone: { hmac: 'confirm' }, read: { from: 'users' } } } },
        },
      },
    });
    expect(JSON.stringify(toNamedRequest(nested, confirm)).match(/hmac/g)).toHaveLength(1);
    expect(toNamedRequest(kickSessions(offlineSigner, 'bob'), { confirm: true })).toEqual({
      op: 'kick_sessions', user: 'bob', session: null, hmac: 'confirm',
    });
    expect(toNamedRequest(dbRequest.createScramUser('bob', 'not-a-secret'), { confirm: true })).toEqual({
      op: 'create_scram_user', name: 'bob', password: 'not-a-secret', roles: [], hmac: 'confirm',
    });
    expect(toNamedRequest(dbRequest.ping(), { confirm: true })).toEqual({ op: 'ping' });
  });

  it('can be built without a session wherever a builder asks for a tag', () => {
    expect(operation(dropFunction('text/slug', { signer: offlineSigner }))).toEqual({ drop_function: 'text/slug' });
    expect(operation(createFunction('text/slug', {
      source: 'return 1', lang: 'shamir', replace: true, signer: offlineSigner,
    }))).not.toHaveProperty('hmac');
  });

  it('keeps the tag another transport made', () => {
    const signer = { hmacTagHex: () => 'ab'.repeat(32) };
    expect(operation(dropTable(signer, 'app', 'main', 'old'))).toMatchObject({ hmac: 'ab'.repeat(32) });
  });
});
