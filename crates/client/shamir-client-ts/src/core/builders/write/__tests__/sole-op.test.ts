/** The operations that have to be the only one of a plain batch, refused by the builder in any other form. */

import { describe, expect, it } from 'vitest';
import type { ObserveOp } from '../../../types/access/observe.js';
import { listActivity, readAudit, readLog, serverMetrics } from '../../admin/activity/wire.js';
import { filter } from '../../read/filter.js';
import { Query } from '../../read/query.js';
import { Batch } from '../batch.js';
import { soleOpMisuse } from '../sole-op.js';

const operations: [name: string, op: ObserveOp][] = [
  ['read_log', readLog({ source: 'ring' })],
  ['read_audit', readAudit({ user: 'alice' })],
  ['server_metrics', serverMetrics()],
];

const alone = (op: ObserveOp) => Batch.create().add('a', op);

describe.each(operations)('%s', (name, op) => {
  it('is built alone, with a condition too', () => {
    expect(alone(op).build().queries).toEqual({ a: op });
    expect(() => Batch.create().add('a', op, { when: filter.eq('age', 1) }).build()).not.toThrow();
  });

  it('is refused beside another operation', () => {
    const batch = alone(op).add('b', Query.from('items'));
    expect(() => batch.build()).toThrow(`Batch.build: ${name} has to be the only operation of its batch`);
    expect(() => alone(op).add('b', op).build()).toThrow('has to be the only operation');
  });

  it('is refused in a transaction', () => {
    expect(() => alone(op).transactional().build()).toThrow(`${name} cannot run in a transaction`);
    expect(soleOpMisuse(alone(op).build(), true)).toBe(`${name} cannot run in a transaction`);
  });

  it('is refused in a nested body at any depth', () => {
    const inner = alone(op).build();
    const nested = Batch.create().subBatch('n', inner);
    const loop = Batch.create().forEach('n', [1, 2], 'row', inner);
    for (const batch of [nested, loop]) {
      expect(() => batch.build()).toThrow(`${name} cannot stand in a nested batch, a loop or a delivery`);
    }
    const deeper = { queries: { o: { batch: { queries: { n: { for_each: inner } } } } } };
    expect(soleOpMisuse(deeper)).toContain('cannot stand in a nested batch');
  });

  it('is refused in what a subscription delivers', () => {
    const deliver = { batch: { batch: alone(op).build() } };
    expect(soleOpMisuse({ queries: { s: { subscribe: [{ table: 'items' }], deliver } } }))
      .toBe(`${name} cannot stand in a nested batch, a loop or a delivery`);
  });
});

describe('any other batch', () => {
  it.each<[what: string, batch: unknown]>([
    ['reads', Batch.create().add('a', Query.from('items')).add('b', Query.from('items')).build()],
    ['another operator call', Batch.create().add('a', listActivity({ scope: 'own', kind: 'all' })).build()],
    ['an operation named like one', Batch.create().add('read_log', Query.from('read_log')).add('b', Query.from('x')).build()],
    ['no batch', undefined],
    ['no operations', { id: 1 }],
  ])('%s is not touched', (_what, batch) => {
    expect(soleOpMisuse(batch, true)).toBeUndefined();
  });
});
