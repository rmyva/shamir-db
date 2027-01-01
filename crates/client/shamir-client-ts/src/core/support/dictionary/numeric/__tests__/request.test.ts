/** Request side of the live failures of task #2434: what the server refused. */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { CURRENT_QUERY_LANG_VERSION } from '../../../../protocol/scram.js';
import { Batch } from '../../../../builders/write/batch.js';
import { Query } from '../../../../builders/read/query.js';
import { filter } from '../../../../builders/read/filter.js';
import * as select from '../../../../builders/read/select.js';
import { wantedNames } from '../session.js';
import { shapeReadQuery } from '../select-slots.js';
import { planRead } from '../request-plan.js';
import { cacheWith, encode, execute, wire } from './fixtures.js';

const RUST = '../../../../../../../../query/shamir-query-types/src/';

describe('query language version', () => {
  it('matches the Rust wire constant', () => {
    const source = readFileSync(new URL(`${RUST}wire/db_message.rs`, import.meta.url), 'utf8');
    const rust = /pub const CURRENT_QUERY_LANG_VERSION: u32 = (\d+);/.exec(source)?.[1];
    expect(CURRENT_QUERY_LANG_VERSION).toBe(Number(rust));
  });
});

describe('batch id', () => {
  it('a string correlation id never reaches the wire (member 0 is unsigned)', () => {
    const decoded = wire(execute({ r: { from: 'users' } }, 'setup-db'), cacheWith([]));
    expect(decoded['batch'].id).toBe(0);
    expect(wire(execute({ r: { from: 'users' } }, 41), cacheWith([]))['batch'].id).toBe(41);
  });
});

describe('select output slots', () => {
  const having = Query.from('t')
    .select([select.field('tag'), select.sum('qty', { alias: 'total' })])
    .groupBy('tag')
    .having(filter.gt('total', 30))
    .orderByAsc('tag')
    .build();

  it('aliases lower to ordinals, HAVING on an alias to its slot', () => {
    const query = wire(execute({ g: having }), cacheWith(['tag', 'qty']))['batch'].queries['0'].op;
    expect(query.select.items.map((item: { alias: unknown }) => Number(item.alias))).toEqual([0, 1]);
    expect(query.group_by.output_slots.map(Number)).toEqual([0]);
    expect(query.group_by.having.field).toEqual({ '0': expect.anything() });
    expect(Number(query.group_by.having.field['0'])).toBe(1);
  });

  it('duplicate selected field labels still report a select refusal', () => {
    const twice = Query.from('t').select([select.field('a'), select.field(['b', 'a'])]).build();
    expect(() => wire(execute({ g: twice }), cacheWith(['a', 'b']))).toThrow(/duplicate output label/);
  });

  it('two colliding group keys are refused at the later key', () => {
    const repeated = Query.from('users').select([select.countAll()])
      .groupBy(['home', 'city'], ['work', 'city']).build();
    expect(() => planRead({ ...repeated })).toThrow(/group_by\.fields\[1\]: another column has the label/);
    expect(() => wire(execute({ g: repeated }), cacheWith(['home', 'city', 'work'])))
      .toThrow(/another column has the label/);

    const selected = Query.from('users').select([select.countAll('city')]).groupBy(['address', 'city']).build();
    expect(() => planRead({ ...selected })).toThrow(/group_by\.fields\[0\]/);
    expect(() => wire(execute({ g: selected }), cacheWith(['address', 'city'])))
      .toThrow(/select the key as a field/);
  });

  it('indexes complete selected paths once, first slot wins, and dots are path-sensitive', () => {
    const query = Query.from('users').select([
      select.field(['a.b'], 'literal_dot'), select.field(['a', 'b'], 'first'), select.field(['a', 'b'], 'again'),
    ]).groupBy(['a', 'b'], ['c', 'd']).build();
    expect(shapeReadQuery({ ...query }).query['group_by']).toMatchObject({ output_slots: [1, 3] });
    const repeated = Query.from('users').select([
      select.field(['a', 'b'], 'first'), select.field(['a', 'b'], 'second'),
    ]).groupBy(['a', 'b']).build();
    expect(shapeReadQuery({ ...repeated }).query['group_by']).toMatchObject({ output_slots: [0] });
  });

  it('slot aliases keep the two group-by values separately addressable', () => {
    const grouped = Query.from('users').select([
      select.field(['home', 'city'], 'home_city'),
      select.field(['work', 'city'], 'work_city'),
      select.countAll(),
    ]).groupBy(['home', 'city'], ['work', 'city']).build();
    const queries = wire(execute({
      grouped,
      home: Query.from('users').where(filter.eq('city', filter.queryRef('grouped', '[].home_city'))).build(),
      work: Query.from('users').where(filter.eq('city', filter.queryRef('grouped', '[].work_city'))).build(),
    }), cacheWith(['home', 'city', 'work']))['batch'].queries;
    expect(queries['0'].op.group_by.output_slots.map(Number)).toEqual([0, 1]);
    expect(queries['1'].op.where.value.steps).toEqual(['all', { projectedColumn: 0n }]);
    expect(queries['2'].op.where.value.steps).toEqual(['all', { projectedColumn: 1n }]);
  });
});

describe('$query paths', () => {
  it('a column reference lowers to [all, field]', () => {
    const batch = Batch.create('b').add('orders_q', Query.from('orders').build());
    batch.forEach('loop', batch.handle('orders_q').column('order_id'), 'oid',
      Batch.create('in').add('r', Query.from('orders').build()));
    const decoded = wire(execute(batch.build().queries), cacheWith(['order_id']));
    const over = decoded['batch'].queries['1'].op.over;
    expect(over.variant).toBe('QueryRef');
    expect(over.steps).toEqual(['all', { field: expect.anything() }]);
  });

  it('a path into a sub-batch names the nested operation slot', () => {
    const inner = Batch.create('in').add('other', Query.from('u').build()).add('found', Query.from('orders').build());
    const batch = Batch.create('b')
      .subBatch('proc', inner)
      .add('conf', Query.from('orders')
        .where(filter.eq('user_id', filter.queryRef('@proc', '.found.records[0].user_id')))
        .build());
    const decoded = wire(execute(batch.build().queries), cacheWith(['user_id']));
    const value = decoded['batch'].queries['1'].op.where.value;
    expect(value.steps.map((step: object) => Object.keys(step)[0])).toEqual(['nestedResult', 'index', 'field']);
    expect(Number(value.steps[0].nestedResult)).toBe(1);
  });
});

describe('schema bounds and deep operands', () => {
  it('integer and float min/max reach the NumDto variants', () => {
    const rule = { path: ['age'], type: 'int', min: 0, max: 1.5 };
    const decoded = wire(
      execute({ s: { set_table_schema: 't', repo: 'main', schema: [rule] } }),
      cacheWith(['age']),
    );
    const schema = decoded['batch'].queries['0'].op.schema[0];
    expect(schema.min.variant).toBe('Int');
    expect(schema.max.variant).toBe('F64');
  });

  it('a nested $cond under AND encodes', () => {
    const cond = (then: string, otherwise: unknown) =>
      filter.cond(filter.gte('score', 50), then as never, otherwise as never);
    const where = filter.and([
      filter.eq('a', 1),
      filter.eq('tier', cond('vip', cond('regular', 'newbie')) as never),
    ]);
    const request = execute({ r: { from: 'users', where } });
    expect(() => encode(request, cacheWith(['a', 'tier', 'score']))).not.toThrow();
  });
});

describe('field-name collection', () => {
  it('sees filter, order, index and row spellings per repository', () => {
    const wanted = wantedNames(execute({
      r: Query.withRepo('other', 't').where(filter.eq('x', 1)).orderByAsc('y').build(),
      i: { create_index: 'by_z', table: 't', repo: 'main', fields: [['z']], unique: false, sorted: false },
    }));
    expect([...wanted.get('other')!].sort()).toEqual(['x', 'y']);
    expect([...wanted.get('main')!]).toEqual(['z']);
  });
});
