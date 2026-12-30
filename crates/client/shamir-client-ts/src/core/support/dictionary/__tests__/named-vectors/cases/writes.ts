/** Inserts, updates, deletes, calls, options of a batch, nested bodies and subscriptions. */

import { filter } from '../../../../../builders/read/filter.js';
import { Query } from '../../../../../builders/read/query.js';
import { subscribe, unsubscribeOp } from '../../../../../builders/stream/subscribe.js';
import { Batch } from '../../../../../builders/write/batch.js';
import { call } from '../../../../../builders/write/call.js';
import { del, insert, update, upsert } from '../../../../../builders/write/write.js';
import { execute } from '../../../numeric/__tests__/fixtures.js';
import type { NamedCase } from '../build-row.js';
import { alone, executing, operation } from '../support/requests.js';

const ada = { name: 'Ada', age: 37 };
const adults = () => filter.gte('age', 18);
const RECORD_IDENTITY = { identity: true } as never;

const changes: readonly NamedCase[] = [
  operation('insert_into', () => insert('users', ada), { name: 'insert' }),
  operation('insert_into', () => insert('users', [ada, { name: 'Bob' }]), { name: 'insert two records' }),
  operation('insert_into', () => insert('users', ada, { repo: 'second', returningFields: ['age', RECORD_IDENTITY] }), {
    name: 'insert into another repository',
  }),
  operation('insert_into', () => insert('users', ada).onConflictSelect(['name', 'age']), {
    name: 'insert or select on conflict', covers: ['ConflictAction:select'],
  }),
  operation('update', () => update('users').where(adults()).set({ name: 'Ada' }).build()),
  operation('update', () => update('users', { repo: 'second' })
    .where(adults())
    .set({ name: 'Ada' })
    .returning('all', ['name'])
    .expectedVersion((1n << 64n) - 1n)
    .build(), { name: 'update returning all', covers: ['UpdateReturnMode:all'] }),
  operation('update', () => update('users').set({ name: 'Ada' }).returning().build(), {
    name: 'update returning changed', covers: ['UpdateReturnMode:changed'],
  }),
  operation('update', () => update('users').set({ name: 'Ada' }).returning('unchanged').build(), {
    name: 'update returning unchanged', covers: ['UpdateReturnMode:unchanged'],
  }),
  operation('set', () => upsert('users', { id: 1 }, { id: 1, ...ada }), { name: 'upsert' }),
  operation('set', () => upsert('users', 'ada', ada, { repo: 'second' }), { name: 'upsert by a scalar key' }),
  operation('delete_from', () => del('users', adults()), { name: 'delete' }),
  operation('delete_from', () => del('users', adults(), { returningFields: ['name'], expectedVersion: 9 }), {
    name: 'delete returning fields',
  }),
  operation('delete_from', () => del('users', adults(), { repo: 'second', returning: true }), {
    name: 'delete returning records',
  }),
];

const calls: readonly NamedCase[] = [
  operation('call', () => call('people.reindex', [37, 'Ada', null, filter.fn('NOW')])),
  operation('call', () => call('people.audit', undefined, { repo: 'second' }), { name: 'call without arguments' }),
  {
    name: 'call with a result',
    covers: ['BatchOp:call', 'FilterValue:QueryRef', 'NavStep:All'],
    request: () => {
      const batch = Batch.create().add('source', Query.from('users').select(['name']));
      return executing(batch.add('audit', call('people.audit', [batch.handle('source').column('name')])));
    },
  },
];

/** A batch of one insert, as `change` leaves it. */
const option = (name: string, covers: readonly string[], change: (batch: Batch) => Batch): NamedCase => ({
  name: `batch ${name}`,
  covers,
  request: () => executing(change(Batch.create().add('a', insert('users', ada)))),
});

const options: readonly NamedCase[] = [
  // The label of a batch and an id that is no number stay with the caller.
  { name: 'batch with a name and an id of text', covers: [], request: () =>
    executing(Batch.create('read-1').name('nightly').add('a', insert('users', ada))) },
  { name: 'batch with the greatest id', covers: [], request: () =>
    executing(Batch.create((1n << 64n) - 1n).add('a', insert('users', ada))) },
  option('transactional', [], (batch) => batch.transactional()),
  ...(['snapshot', 'serializable', 'pessimistic'] as const).map((isolation) =>
    option(isolation, [`IsolationLevel:${isolation}`], (batch) => batch.transactional(isolation))),
  ...(['buffered', 'synced'] as const).map((level) =>
    option(level, [`RequestDurability:${level}`], (batch) => batch.durability(level))),
  ...(['sync', 'async'] as const).map((mode) =>
    option(`with ${mode} indexes`, [`IndexVisibility:${mode}`], (batch) => batch.indexVisibility(mode))),
  // The type of a batch has the member, the builder has no method for it.
  { name: 'batch that waits', covers: ['VisibilityWait:bounded'], request: () => {
    const batch = Batch.create().add('a', insert('users', ada)).build();
    batch.visibility_wait = { mode: 'bounded', timeout_ms: 250 };
    return { op: 'execute', query_version: 5, db: 'app', batch };
  } },
  option('that returns nothing by itself', [], (batch) => batch.returnAll(false)),
  option('that returns one result', [], (batch) => batch.add('b', insert('users', ada)).returnOnly(['@b'])),
  option('with limits', [], (batch) => batch.limits({ max_queries: 20, max_offset: 7 })),
  option('with conditions', ['BatchOp:update'], (batch) => batch
    .add('silent', update('users').set({ age: 38 }).build(), { returnResult: false, after: ['a'] })
    .add('guarded', insert('users', ada), { when: adults(), abortOnSkip: true, after: ['@a', 'silent'] })
    .add('referring', insert('users', ada), {
      when: filter.valueGte(filter.queryRef('a', '[0].age'), 18),
    })),
  {
    name: 'batch with branches',
    covers: ['Filter:not', 'Filter:or'],
    request: () => executing(Batch.create().switchCase([
      { alias: 'old', condition: filter.gte('age', 65), op: insert('users', { body: 'old' }) },
      { alias: 'adult', condition: adults(), op: insert('users', { body: 'adult' }) },
    ], { alias: 'young', op: insert('users', { body: 'young' }) })),
  },
];

const nested: readonly NamedCase[] = [
  {
    name: 'batch in a batch',
    covers: ['BatchOp:batch', 'FilterValue:Param', 'DVal:Executable'],
    request: () => executing(Batch.create()
      .add('source', Query.from('users').select(['age']))
      .subBatch('nested', Batch.create().add('add', insert('users', {
        age: filter.param('years'), name: filter.param('$who'),
      })), { bind: { years: filter.queryRef('source', '[0].age'), $who: 'Ada' }, after: ['source'] })),
  },
  {
    // One binding whose name starts with `$` is no tag.
    name: 'batch with a binding named like a tag',
    covers: ['BatchOp:batch', 'FilterValue:Param'],
    request: () => executing(Batch.create().subBatch(
      '$fn',
      Batch.create().add('$i64', insert('users', { age: filter.param('$map') })),
      { bind: { $map: 5 } },
    )),
  },
  {
    name: 'loop over a result',
    covers: ['BatchOp:for_each', 'FilterValue:QueryRef', 'FilterValue:Param'],
    request: () => executing(Batch.create()
      .add('source', Query.from('users').select(['age']))
      .forEach('loop', filter.queryRef('source', '[].age'), 'years', Batch.create()
        .add('save', upsert('users', { age: filter.param('years') }, { age: filter.param('years') }), {
          returnResult: false,
        }), { after: ['source'] })),
  },
  {
    name: 'loop in another repository',
    covers: ['BatchOp:for_each', 'FilterValue:Array'],
    request: () => executing(Batch.create().forEach('loop', [18, 65], 'years', Batch.create()
      .add('add', insert('users', { age: filter.param('years') }, { repo: 'second' })))),
  },
];

const subscriptions: readonly NamedCase[] = [
  operation('subscribe', () => subscribe({ table: 'users' }), {
    name: 'subscribe', covers: ['EventMask:all'],
  }),
  operation('subscribe', () => subscribe([
    { table: 'users', on: ['put'], where: adults(), deliver: 'records' },
    { store: 'second', table: 'users', on: ['delete'], where: filter.exists('city'), deliver: 'records' },
  ], { initial: true, fromVersion: (1n << 53n) + 1n, incarnations: true }), {
    name: 'subscribe to two tables', covers: ['EventMask:put', 'EventMask:delete', 'DeliverMode:records'],
  }),
  operation('subscribe', () => subscribe({ table: 'users', deliver: 'keys' }), {
    name: 'subscribe to keys', covers: ['DeliverMode:keys'],
  }),
  operation('subscribe', () => subscribe({
    table: 'users',
    handle: (batch) => batch.add('log', insert('log', {
      name: filter.event('table'),
      body: filter.event('op'),
      id: filter.event('key'),
      total: filter.event('commit_version'),
      score: filter.param('weight'),
    })),
    bind: { weight: 2 },
  }), {
    name: 'subscribe with a reaction',
    covers: [
      'DeliverMode:batch', 'FilterValue:Reactive', 'ReactiveEventField:Table', 'ReactiveEventField:Op',
      'ReactiveEventField:Key', 'ReactiveEventField:CommitVersion',
    ],
  }),
  operation('subscribe', () => subscribe({
    store: 'second',
    table: 'users',
    call: call('people.changed', [filter.event('key')], { repo: 'second' }),
  }), { name: 'subscribe with a call', covers: ['DeliverMode:call', 'FilterValue:Reactive'] }),
  {
    // Nothing is written, yet the names of the subscription have to exist.
    name: 'subscribe beside a read',
    covers: ['BatchOp:subscribe', 'BatchOp:from'],
    request: () => executing(Batch.create()
      .add('present', Query.from('users').where(filter.eq('email', 'ada@example.com')))
      .subscribe('future', { table: 'users', where: adults() })),
  },
  operation('unsubscribe', () => unsubscribeOp((1n << 64n) - 1n)),
];

/** One case whose alias is written with the marker of a reference. */
const aliases: readonly NamedCase[] = [
  { name: 'alias with a marker', covers: ['BatchOp:insert_into'], request: () => execute({ '@a': insert('users', ada) }) },
  {
    name: 'operation as it is written by hand',
    covers: ['BatchOp:from'],
    // The builder writes a path as an array; a single name may stand alone.
    request: () => alone({ from: ['main', 'users'], where: { op: 'eq', field: 'age', value: 1 } }),
  },
];

export const writes: readonly NamedCase[] = [
  ...changes, ...calls, ...options, ...nested, ...subscriptions, ...aliases,
];
