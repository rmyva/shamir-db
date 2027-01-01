/**
 * A value that would be sent as another one (a `Date`, `Map`, `Set` or other
 * built-in, an object with `toJSON`, a class instance without own members) is
 * refused wherever a value is lowered.
 */

import { describe, expect, it } from 'vitest';

import '../../../../../../root/request.js';
import { lowerDbRequest } from '../../db-bridge.js';
import { migrationFloat as float } from '../../../../../../../../builders/admin/schema-migration/model/float.js';
import { expression } from '../../../../../../../../builders/read/expression.js';
import { filter } from '../../../../../../../../builders/read/filter.js';
import { Query } from '../../../../../../../../builders/read/query.js';
import { select, selectExpr } from '../../../../../../../../builders/read/select.js';
import { insert, update, upsert } from '../../../../../../../../builders/write/write.js';
import { addSchemaRule, field } from '../../../../../../../../builders/ddl/index.js';
import { DictionaryCache, RepoDictionaryScope } from '../../../../../../../dictionary/dictionary-cache.js';

import type { WriteValue } from '../../../../../../../../types/write/write.js';
import type { BridgeDictionary } from '../../lower-schema.js';

function scope(): BridgeDictionary {
  const cache = new DictionaryCache();
  cache.applySnapshots([
    {
      database: 'db',
      repo: 'main',
      incarnation: new Uint8Array(16),
      watermark: 9n,
      complete: true,
      entries: [
        [1n, 'a'],
        [2n, 'b'],
        [3n, 'f64'],
      ],
    },
  ]);
  return new RepoDictionaryScope(cache, 'db', 'main') as unknown as BridgeDictionary;
}

type Lowered = { batch: { queries: Record<string, { op: Record<string, unknown> }> } };

const lowered = (op: object): Record<string, unknown> => {
  const request = lowerDbRequest(
    { op: 'execute', query_version: 5, db: 'db', batch: { id: 1, queries: { s: op } } },
    { dictionary: scope() },
  ) as unknown as Lowered;
  return request.batch.queries['0']!.op;
};

class Hidden {
  #cents = 5;
  get cents(): number {
    return this.#cents;
  }
}

/** What a deep copy makes that keeps the class. */
const copiedFloat: unknown = Object.assign(Object.create(Object.getPrototypeOf(float(5)) as object), { value: 5 });

const ODD: readonly unknown[] = [
  new Date(0), new Map([['a', 1]]), new Set([1]), new Float32Array(1), /a/, new Hidden(),
  { toJSON: () => 'x' }, copiedFloat,
];

const SLOTS: readonly (readonly [string, (value: never) => object])[] = [
  ['an insert row', (value) => insert('t', { a: value })],
  ['a list in an insert row', (value) => insert('t', { a: [value] })],
  ['update set', (value) => update('t').set({ a: value }).build()],
  ['an upsert value', (value) => upsert('t', { a: 1 }, { b: value })],
  ['a filter literal', (value) => Query.from('t').where(filter.eq('a', value)).build()],
  ['a schema default', (value) => addSchemaRule('t', field(['a']).default(value).build())],
];

describe('bridge: a value that is no plain value', () => {
  it.each(SLOTS)('is refused in %s', (_slot, make) => {
    for (const value of ODD) {
      expect(() => lowered(make(value as never))).toThrow(/plain objects only/);
    }
  });

  it('a function is not sent as an empty map', () => {
    expect(() => lowered(insert('t', { a: (() => 1) as never }))).toThrow(/plain objects only/);
  });

  it('a class instance with own members is sent as its members', () => {
    class Point {
      b = 1;
    }
    expect(lowered(insert('t', { a: new Point() as never }))).toEqual(lowered(insert('t', { a: { b: 1 } })));
  });

  it('a record with a field named f64 stays a record', () => {
    const [row] = lowered(insert('t', { f64: 2, a: 1 }))['records_idmsgpack'] as Uint8Array[];
    // A two-entry map, not the float 2.
    expect(row![0]).toBe(0x82);
  });

  it('a record whose only field is f64 stays a record', () => {
    const [row] = lowered(insert('t', { f64: 2 }))['records_idmsgpack'] as Uint8Array[];
    expect(row![0]).toBe(0x81);
    const [nested] = lowered(insert('t', { a: { f64: 2 } }))['records_idmsgpack'] as Uint8Array[];
    // A one-entry map under `a`: fixmap, key bin, fixmap, not the marker cb.
    expect(nested![0]).toBe(0x81);
    expect(nested!.includes(0xcb)).toBe(false);
  });
});

describe('a missing value', () => {
  const missing = undefined as never;

  it('is refused in the key of an upsert, where null would find another record', () => {
    const keys: readonly WriteValue[] = [{ a: missing }, { a: 1, b: missing }, { a: { b: [missing] } }, missing];
    for (const key of keys) {
      expect(() => lowered(upsert('t', key, { b: 1 }))).toThrow(/a required member cannot be undefined/);
    }
    expect(() => lowered(upsert('t', { a: null }, { b: 1 }))).not.toThrow();
  });

  it('is refused as a record', () => {
    expect(() => lowered(insert('t', [{ a: 1 }, missing]))).toThrow(/a required member cannot be undefined/);
  });

  it('is null as a field of a record', () => {
    expect(lowered(insert('t', { a: missing }))).toEqual(lowered(insert('t', { a: null })));
    expect(lowered(upsert('t', { a: 1 }, { b: missing }))).toEqual(lowered(upsert('t', { a: 1 }, { b: null })));
    expect(lowered(update('t').set({ a: [missing] }).build())).toEqual(lowered(update('t').set({ a: [null] }).build()));
  });
});

describe('an integer goes out exactly or not at all', () => {
  const LOSSY: readonly number[] = [2 ** 53, 2 ** 60, NaN, Infinity, -Infinity];
  const WRITES: readonly (readonly [string, (value: number) => object])[] = [
    ['insert row', (v) => insert('t', [{ a: v }])],
    ['nested insert row', (v) => insert('t', [{ a: [{ b: v }] }])],
    ['update set', (v) => update('t').set({ a: v }).build()],
    ['upsert key', (v) => upsert('t', { a: v }, { b: 1 })],
    ['filter value', (v) => Query.from('t').where(filter.eq(['a'], v)).build()],
    ['filter value via litU64', (v) => Query.from('t').where(filter.eq(['a'], filter.litU64(v))).build()],
    ['vector query', (v) => Query.from('t').where(filter.vectorSimilarity(['a'], [v], 1)).build()],
  ];

  it.each(WRITES)('refuses a number that cannot be exact: %s', (_name, build) => {
    // A finite float is exact as a float, also inside a vector.
    const values = _name === 'vector query' ? [NaN, Infinity] : LOSSY;
    for (const value of values) expect(() => lowered(build(value)), String(value)).toThrow();
  });

  it('sends litU64 between 2^53 and i64::MAX exactly', () => {
    for (const value of [(1n << 53n) + 1n, (1n << 63n) - 1n]) {
      expect(filter.litU64(value)).toBe(value);
      const op = lowered(Query.from('t').where(filter.eq(['a'], filter.litU64(value))).build());
      expect((op['where'] as { value: unknown }).value).toEqual({ variant: 'Int', value });
    }
  });
});

describe('a member beside a $ sentinel is refused', () => {
  const EXTRA: readonly object[] = [
    { $param: 'p', path: 'x' },
    { $fn: 'now', path: 'x' },
    { $ref: ['a'], path: 'x' },
    { $expr: { op: 'add', args: [1, 2] }, path: 'x' },
    { $cond: { if: filter.eq(['a'], 1), then: 1, else: 2 }, path: 'x' },
    { $event: 'table', path: 'x' },
    { $fn: { name: 'f', args: [], extra: 1 } },
    { $expr: { op: 'add', args: [1, 2], extra: 1 } },
    { $cond: { if: filter.eq(['a'], 1), then: 1, else: 2, extra: 1 } },
  ].map(expression);

  it.each(EXTRA.map((value) => [JSON.stringify(value), value] as const))('%s', (_name, value) => {
    const where = { op: 'eq', field: ['a'], value } as never;
    expect(() => lowered(Query.from('t').where(where).build())).toThrow(/carries no member|no member/);
  });
});

describe('two aliases for one operation slot are refused', () => {
  it('names the alias of a raw batch', () => {
    const request = {
      op: 'execute', query_version: 5, db: 'db',
      batch: { id: 1, queries: { a: { from: 't' }, '@a': { from: 'u' } } },
    };
    expect(() => lowerDbRequest(request, { dictionary: scope() })).toThrow(/"a"/);
  });
});

describe('float and unsigned members', () => {
  const big = (1n << 64n) - 1n;

  it('takes a fractional oversample', () => {
    const op = lowered(Query.from('t').where(filter.vectorSimilarity(['a'], [1], 2, { oversample: 1.5 })).build());
    expect((op['where'] as { oversample: number }).oversample).toBe(1.5);
    for (const bad of [NaN, Infinity]) {
      const where = filter.vectorSimilarity(['a'], [1], 2, { oversample: bad });
      expect(() => lowered(Query.from('t').where(where).build())).toThrow(/finite/);
    }
  });

  it('writes what float() returns as a float in every slot', () => {
    const [row] = lowered(insert('t', { a: float(5) }))['records_idmsgpack'] as Uint8Array[];
    expect([...row!].slice(-9)).toEqual([0xcb, 0x40, 0x14, 0, 0, 0, 0, 0, 0]);
    expect(lowered(update('t').set({ a: [float(-0), 5] }).build())['set'])
      .toEqual({ entries: [{ key: 1n, value: [{ f64: -0 }, 5] }] });
    const read = lowered(Query.from('t').where(filter.in_('a', [float(5), float(1e300), 5])).build());
    expect(read['where']).toMatchObject({
      values: [{ variant: 'Float', value: 5 }, { variant: 'Float', value: 1e300 }, { variant: 'Int', value: 5 }],
    });
    const rule = field(['a']).f64().min(float(5)).max(5).oneOf([float(5), { b: float(-0) }]).build();
    expect(lowered(addSchemaRule('t', rule))['rule']).toMatchObject({
      min: { variant: 'F64', '0': 5 },
      max: { variant: 'Int', '0': 5 },
      one_of: [{ f64: 5 }, { entries: [{ key: 2n, value: { f64: -0 } }] }],
    });
    const page = lowered(Query.from('t').orderByAsc('a').after([float(5), 5]).build());
    expect(page['pagination']).toMatchObject({ key: [{ f64: 5 }, 5] });
    const constants = [select.expr(selectExpr.literal(float(5)), 'x'), select.expr(selectExpr.literal(5), 'y')];
    expect(lowered(Query.from('t').select(constants).build())['select']).toMatchObject({
      items: [{ expr: { value: { variant: 'Float', '0': 5 } } }, { expr: { value: { variant: 'Int', '0': 5 } } }],
    });
  });

  it('refuses above-i64 bigint ordering comparisons but preserves equality and strings', () => {
    expect(() => lowered(Query.from('t').where(filter.gt('a', 2 ** 53)).build()))
      .toThrow(/integer beyond the safe range/);

    const value = (1n << 63n) + 7n;
    for (const op of [filter.gt, filter.gte, filter.lt, filter.lte]) {
      expect(() => lowered(Query.from('t').where(op('a', value)).build()))
        .toThrow(/beyond i64::MAX cannot be used in an ordering comparison/);
      expect(() => lowered(Query.from('t').where(op('a', filter.litU64(value))).build()))
        .toThrow(/beyond i64::MAX cannot be used in an ordering comparison/);
    }

    const eq = lowered(Query.from('t').where(filter.eq('a', filter.litU64(value))).build());
    expect(eq['where']).toMatchObject({ value: { variant: 'String', value: value.toString() } });
    const string = lowered(Query.from('t').where(filter.gt('a', value.toString())).build());
    expect(string['where']).toMatchObject({ value: { variant: 'String', value: value.toString() } });
  });

  it('refuses above-i64 bigint literals in every direct ordering comparison', () => {
    const value = (1n << 63n) + 7n;
    const comparisons: readonly (readonly [string, () => object])[] = [
      ['between from', () => Query.from('t').where(filter.between('a', value, 10)).build()],
      ['between to', () => Query.from('t').where(filter.between('a', 10, value)).build()],
      ['value_compare left', () => Query.from('t').where(filter.valueGt(value, 10)).build()],
      ['value_compare right', () => Query.from('t').where(filter.valueLt(10, value)).build()],
      ['computed value', () => Query.from('t').where(filter.computed('length', 'a', 'gt', value)).build()],
    ];
    for (const [name, build] of comparisons) {
      expect(() => lowered(build()), name).toThrow(/beyond i64::MAX cannot be used in an ordering comparison/);
    }
  });

  it('preserves equality, string ordering and the i64::MAX ordering boundary', () => {
    const above = (1n << 63n) + 7n;
    const atMax = (1n << 63n) - 1n;
    const preserved: readonly (readonly [string, () => object])[] = [
      ['field equality', () => Query.from('t').where(filter.eq('a', above)).build()],
      ['value equality', () => Query.from('t').where(filter.valueEq(above, 1)).build()],
      ['computed equality', () => Query.from('t').where(filter.computed('length', 'a', 'eq', above)).build()],
      ['ordinary string ordering', () => Query.from('t').where(filter.gt('a', 'z')).build()],
      ['between at i64::MAX', () => Query.from('t').where(filter.between('a', atMax, atMax)).build()],
      ['value_compare at i64::MAX', () => Query.from('t').where(filter.valueGte(atMax, atMax)).build()],
      ['computed at i64::MAX', () => Query.from('t').where(filter.computed('length', 'a', 'gte', atMax)).build()],
    ];
    for (const [name, build] of preserved) {
      expect(() => lowered(build()), name).not.toThrow();
    }

    const string = lowered(Query.from('t').where(filter.gt('a', 'z')).build());
    expect(string['where']).toMatchObject({ value: { variant: 'String', value: 'z' } });
    const boundary = lowered(Query.from('t').where(filter.gt('a', atMax)).build());
    expect(boundary['where']).toMatchObject({ value: { variant: 'Int', value: atMax } });
  });

  it('writes litU64 above i64::MAX as the number', () => {
    const rows = [
      lowered(update('t').set({ a: filter.litU64(big) }).build())['set'],
      lowered(upsert('t', { a: 1 }, { b: filter.litU64(big) }))['value'],
    ] as { entries: { value: unknown }[] }[];
    for (const row of rows) expect(row.entries[0]!.value).toBe(big);
    const insertRow = lowered(insert('t', [{ a: filter.litU64(big) }]))['records_idmsgpack'] as Uint8Array[];
    expect([...insertRow[0]!].slice(-9)).toEqual([0xcf, 255, 255, 255, 255, 255, 255, 255, 255]);
  });

  it('filters by the decimal text, and refuses it where the text could be stored', () => {
    const op = lowered(Query.from('t').where(filter.eq(['a'], filter.litU64(big))).build());
    expect((op['where'] as { value: unknown }).value).toEqual({ variant: 'String', value: big.toString() });
    const computed = filter.fn('null/coalesce', [filter.litU64(big)]);
    expect(() => lowered(update('t').set({ a: computed }).build())).toThrow(/no exact literal/);
    expect(() => lowered(insert('t', [{ a: computed }]))).toThrow(/no exact literal/);
    const compared = filter.cond(filter.eq(['a'], filter.litU64(big)), 1, 2);
    expect(() => lowered(update('t').set({ a: compared }).build())).not.toThrow();
    const branch = filter.cond(filter.eq(['a'], 1), filter.litU64(big), 2);
    expect(() => lowered(update('t').set({ a: branch }).build())).toThrow(/no exact literal/);
    const rule = addSchemaRule('t', field(['a']).any().default(filter.litU64(big)).build());
    expect(() => lowered(rule)).toThrow(/no exact literal/);
    const body = { id: 2, queries: { q: { from: 't' } } };
    expect(() => lowered({ batch: body, bind: { p: big } })).toThrow(/no exact literal/);
    expect(() => lowered({ over: [big], bind_row: 'p', for_each: body })).toThrow(/no exact literal/);
    expect(() => lowered({ call: 'f', params: [big] })).toThrow(/no exact literal/);
  });
});
