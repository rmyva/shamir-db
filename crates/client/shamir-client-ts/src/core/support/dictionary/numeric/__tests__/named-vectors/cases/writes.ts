import type { NamedCase } from '../build-row.js';
import { Batch } from '../../../../../../builders/write/batch.js';
import { call } from '../../../../../../builders/write/call.js';
import { del, insert, update, upsert } from '../../../../../../builders/write/write.js';
import { Query } from '../../../../../../builders/read/query.js';
import { filter } from '../../../../../../builders/read/filter.js';
import { execute } from '../../fixtures.js';
import { BATCH_OP_VARIANTS } from '../../../../../../support/wire-dict/adapters/c4m/batch-op.js';

const batchOpLabel = (wire: string): string => {
  const variant = BATCH_OP_VARIANTS.find(([name]) => name === wire);
  if (variant === undefined) throw new TypeError(`undeclared BatchOp variant: ${wire}`);
  return `op:${variant[0]}`;
};

const writeBatch = (queries: Record<string, unknown>): object => execute(queries);
const person = { age: 37, name: 'Ada' };
const selector = () => filter.eq('age', 37);

const writesCore: readonly NamedCase[] = [
  { name: 'write-insert', covers: [batchOpLabel('insert_into'), 'write:insert'], request: () => writeBatch({ add: insert('people', person) }) },
  { name: 'write-insert-many', covers: [batchOpLabel('insert_into'), 'write:insert', 'write:many'], request: () => writeBatch({ add: insert('people', [{ age: 37, name: 'Ada' }, { age: 41, name: 'Grace' }]) }) },
  { name: 'write-insert-repo', covers: [batchOpLabel('insert_into'), 'write:insert', 'repo:second'], request: () => writeBatch({ add: insert('people', person, { repo: 'second' }) }) },
  { name: 'write-insert-returning-fields', covers: [batchOpLabel('insert_into'), 'write:insert', 'returning:fields'], request: () => writeBatch({ add: insert('people', person, { returningFields: ['age', 'name'] }) }) },
  { name: 'write-insert-conflict-select', covers: [batchOpLabel('insert_into'), 'write:insert', 'conflict:select'], request: () => writeBatch({ add: insert('people', person).onConflictSelect(['name']) }) },
  { name: 'write-update', covers: [batchOpLabel('update'), 'write:update'], request: () => writeBatch({ change: update('people').where(selector()).set({ name: 'Ada Lovelace' }).build() }) },
  { name: 'write-update-returning-changed', covers: [batchOpLabel('update'), 'write:update', 'returning:changed'], request: () => writeBatch({ change: update('people').where(selector()).set({ name: 'Ada Lovelace' }).returning('changed', ['age', 'name']).build() }) },
  { name: 'write-update-returning-matched', covers: [batchOpLabel('update'), 'write:update', 'returning:matched'], request: () => writeBatch({ change: update('people').where(selector()).set({ name: 'Ada Lovelace' }).returning('matched').build() }) },
  { name: 'write-update-repo-version', covers: [batchOpLabel('update'), 'write:update', 'repo:second', 'write:expected-version'], request: () => writeBatch({ change: update('people', { repo: 'second' }).where(selector()).set({ age: 38 }).expectedVersion(9n).build() }) },
  { name: 'write-set-upsert', covers: [batchOpLabel('set'), 'write:set', 'write:upsert'], request: () => writeBatch({ save: upsert('people', { name: 'Ada' }, { age: 37, name: 'Ada' }) }) },
  { name: 'write-set-repo', covers: [batchOpLabel('set'), 'write:set', 'repo:second'], request: () => writeBatch({ save: upsert('people', { name: 'Grace' }, { age: 41, name: 'Grace' }, { repo: 'second' }) }) },
  { name: 'write-delete', covers: [batchOpLabel('delete_from'), 'write:delete'], request: () => writeBatch({ remove: del('people', selector()) }) },
  { name: 'write-delete-returning', covers: [batchOpLabel('delete_from'), 'write:delete', 'returning:fields'], request: () => writeBatch({ remove: del('people', selector(), { returningFields: ['age', 'name'] }) }) },
  { name: 'write-delete-returning-all-version', covers: [batchOpLabel('delete_from'), 'write:delete', 'returning:all', 'write:expected-version'], request: () => writeBatch({ remove: del('people', selector(), { returning: true, expectedVersion: 9n }) }) },
  { name: 'write-unknown-empty-dictionary', covers: [batchOpLabel('insert_into'), 'dictionary:empty', 'write:insert'], dictionary: 'empty', request: () => writeBatch({ add: insert('unregistered_table', { unregistered_field: 1 }) }) },
];

const dependencies: readonly NamedCase[] = [
  {
    name: 'write-query-reference-insert', covers: [batchOpLabel('from'), batchOpLabel('insert_into'), 'operand:$query', 'write:insert'],
    request: () => {
      const batch = Batch.create('query-reference');
      batch.add('source', Query.from('people').where(selector()).select(['age']).build());
      batch.add('copy', insert('people', { age: batch.handle('source').first().field('age'), name: 'Ada copy' }));
      return writeBatch(batch.build().queries);
    },
  },
  {
    name: 'write-query-reference-update', covers: [batchOpLabel('from'), batchOpLabel('update'), 'operand:$query', 'write:update'],
    request: () => {
      const batch = Batch.create('query-update');
      batch.add('source', Query.from('people').where(selector()).select(['name']).build());
      batch.add('change', update('people').where(selector()).set({ name: batch.handle('source').first().field('name') }).build());
      return writeBatch(batch.build().queries);
    },
  },
  {
    name: 'write-param-insert', covers: [batchOpLabel('batch'), batchOpLabel('insert_into'), 'operand:$param', 'write:insert'],
    request: () => {
      const inner = Batch.create('bound-write').add('add', insert('people', { age: filter.param('age'), name: filter.param('name') }));
      const outer = Batch.create('bind-write').subBatch('nested', inner, { bind: { age: 37, name: 'Ada' } });
      return writeBatch(outer.build().queries);
    },
  },
  {
    name: 'write-param-update', covers: [batchOpLabel('batch'), batchOpLabel('update'), 'operand:$param', 'write:update'],
    request: () => {
      const inner = Batch.create('bound-update').add('change', update('people').where(filter.eq('age', filter.param('oldAge'))).set({ age: filter.param('newAge') }).build());
      const outer = Batch.create('bind-update').subBatch('nested', inner, { bind: { oldAge: 37, newAge: 38 } });
      return writeBatch(outer.build().queries);
    },
  },
  {
    name: 'write-after', covers: [batchOpLabel('insert_into'), batchOpLabel('update'), 'batch:after'],
    request: () => {
      const batch = Batch.create('after');
      batch.add('first', insert('people', person));
      batch.add('second', update('people').where(selector()).set({ age: 38 }).build(), { after: ['first'] });
      return writeBatch(batch.build().queries);
    },
  },
  {
    name: 'write-when', covers: [batchOpLabel('insert_into'), 'batch:when'],
    request: () => {
      const batch = Batch.create('when');
      batch.add('guarded', insert('people', person), { when: filter.gte('age', 18) });
      return writeBatch(batch.build().queries);
    },
  },
  {
    name: 'write-query-when', covers: [batchOpLabel('from'), batchOpLabel('insert_into'), 'batch:when', 'operand:$query'],
    request: () => {
      const batch = Batch.create('query-when');
      batch.add('source', Query.from('people').where(selector()).select(['age']).build());
      batch.add('guarded', insert('people', { age: 38, name: 'Ada II' }), {
        when: filter.valueGte(batch.handle('source').first().field('age'), 18),
      });
      return writeBatch(batch.build().queries);
    },
  },
  {
    name: 'write-call', covers: [batchOpLabel('call')],
    request: () => writeBatch({ invoke: call('people.reindex', [37, 'Ada']) }),
  },
  {
    name: 'write-call-repo', covers: [batchOpLabel('from'), batchOpLabel('call'), 'repo:second', 'operand:$query'],
    request: () => {
      const batch = Batch.create('call-ref');
      batch.add('source', Query.from('people').select(['name']).build());
      batch.add('invoke', call('people.audit', [batch.handle('source').column('name')], { repo: 'second' }));
      return writeBatch(batch.build().queries);
    },
  },
  {
    name: 'write-batch-nested', covers: [batchOpLabel('batch'), 'batch:nested'],
    request: () => {
      const inner = Batch.create('inner').add('add', insert('people', person));
      const outer = Batch.create('outer').subBatch('nested', inner);
      return writeBatch(outer.build().queries);
    },
  },
  {
    name: 'write-for-each-query-param', covers: [batchOpLabel('for_each'), 'batch:for-each', 'operand:$query', 'operand:$param'],
    request: () => {
      const batch = Batch.create('foreach-write');
      batch.add('source', Query.from('people').select(['age']).build());
      const body = Batch.create('each-person').add('save', upsert('people', { age: filter.param('personAge') }, { age: filter.param('personAge'), name: 'seen' }));
      batch.forEach('loop', batch.handle('source').column('age'), 'personAge', body, { after: ['source'] });
      return writeBatch(batch.build().queries);
    },
  },
  {
    name: 'write-for-each-literal', covers: [batchOpLabel('for_each'), 'batch:for-each', 'operand:$param'],
    request: () => {
      const body = Batch.create('literal-loop-body').add('add', insert('people', { age: filter.param('row'), name: 'literal' }));
      const batch = Batch.create('literal-loop').forEach('loop', [18, 21], 'row', body);
      return writeBatch(batch.build().queries);
    },
  },
];

const subscriptions: readonly NamedCase[] = [
  {
    name: 'subscription-records', covers: [batchOpLabel('subscribe'), 'subscription:records'],
    request: () => {
      const batch = Batch.create('subscribe-records');
      batch.subscribe('watch', { table: 'people', on: ['put', 'delete'], where: filter.gte('age', 18), deliver: 'records' }, { initial: true, fromVersion: 12n });
      return writeBatch(batch.build().queries);
    },
  },
  {
    name: 'subscription-keys-second-repo', covers: [batchOpLabel('subscribe'), 'subscription:keys', 'repo:second'],
    request: () => {
      const batch = Batch.create('subscribe-keys');
      batch.subscribe('watch', { store: 'second', table: 'people', on: ['any'], deliver: 'keys' }, { incarnations: true });
      return writeBatch(batch.build().queries);
    },
  },
  {
    name: 'subscription-batch-delivery', covers: [batchOpLabel('subscribe'), 'subscription:batch', 'expr:$event'],
    request: () => {
      const batch = Batch.create('subscribe-batch');
      batch.subscribe('watch', {
        table: 'people',
        handle: (body) => body.add('audit', insert('audit_log', { table: filter.event('table'), action: filter.event('op') })),
      });
      return writeBatch(batch.build().queries);
    },
  },
  {
    name: 'subscription-call-delivery', covers: [batchOpLabel('subscribe'), 'subscription:call', 'expr:$event'],
    request: () => {
      const batch = Batch.create('subscribe-call');
      batch.subscribe('watch', {
        store: 'second', table: 'people',
        call: call('people.on_change', [filter.event('table'), filter.event('op')], { repo: 'second' }),
      });
      return writeBatch(batch.build().queries);
    },
  },
  {
    name: 'subscription-after', covers: [batchOpLabel('insert_into'), batchOpLabel('subscribe'), batchOpLabel('delete_from'), 'subscription:records', 'batch:after'],
    request: () => {
      const batch = Batch.create('subscribe-after');
      batch.add('seed', insert('people', person));
      batch.subscribe('watch', { table: 'people' });
      batch.add('cleanup', del('people', selector()), { after: ['watch'] });
      return writeBatch(batch.build().queries);
    },
  },
];

export const writes: readonly NamedCase[] = [...writesCore, ...dependencies, ...subscriptions];

export const planReplies: Record<string, () => object> = {};
