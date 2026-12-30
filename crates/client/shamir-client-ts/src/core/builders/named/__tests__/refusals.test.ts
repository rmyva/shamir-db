/**
 * What `toNamedRequest` refuses, and the place it names. The places are those
 * of the reader in Rust: the second table takes them from the shared vectors.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { isOutcomeUnknown } from '../../../support/errors.js';
import { untag } from '../../../support/dictionary/__tests__/named-vectors/tags.js';
import type { WriteValue } from '../../../types/write/write.js';
import { functionalIndex } from '../../ddl/index.js';
import { createCursor } from '../../read/cursor.js';
import { filter } from '../../read/filter.js';
import { Query } from '../../read/query.js';
import { Batch } from '../../write/batch.js';
import { call } from '../../write/call.js';
import { insert, update } from '../../write/write.js';
import {
  NamedFormError,
  dbRequest,
  toNamedRequest,
  type BatchBody,
  type NamedRequest,
  type RootRequest,
} from '../index.js';

/** The refusal of `named`; the test fails when there is none. */
function refusalOf(named: () => NamedRequest): NamedFormError {
  try {
    named();
  } catch (error) {
    expect(error).toBeInstanceOf(NamedFormError);
    return error as NamedFormError;
  }
  throw new Error('nothing was refused');
}

const body = (value: unknown): BatchBody => insert('users', { body: value as WriteValue });
const where = (value: unknown): BatchBody => Query.from('users').where(filter.eq('n', value as null));
const looped: unknown[] = [];
looped.push(looped);

const STORED = '$.batch.queries._.values[0].body';
const VALUE = '$.batch.queries._.where.value';

describe('refused in a batch', () => {
  it.each<[what: string, build: () => BatchBody, place: string, reason: RegExp]>([
    ['a number that has lost digits', () => body(2 ** 53), STORED, /pass a bigint/],
    ['a number no JSON has', () => body(NaN), STORED, /finite/],
    ['an infinite number to compare with', () => where(-Infinity), VALUE, /finite/],
    ['a stored integer beyond 64 bits', () => body(1n << 64n), STORED, /beyond 64 bits/],
    ['a stored integer below i64', () => body(-(1n << 63n) - 1n), STORED, /beyond 64 bits/],
    ['an argument of a call beyond i64', () => call('f', [1n << 63n]), '$.batch.queries._.params[0]', /beyond i64/],
    ['a date', () => body({ at: new Date(0) }), `${STORED}.at`, /not a Date/],
    ['a set', () => body(new Set([1])), STORED, /not a Set/],
    ['a function', () => body(() => 1), STORED, /a function has no named form/],
    ['a list that holds itself', () => body(looped), `${STORED}${'[0]'.repeat(256 - 6)}`, /nested deeper than 256/],
    ['an object to compare with that no builder made', () => where({ $fn: 'NOW' }), VALUE, /filter\.\*/],
    ['a tag from outside to compare with', () => where({ $i64: '5' }), VALUE, /filter\.\*/],
    ['a field of the record as a stored value', () => body(filter.ref('age')), STORED, /argument of filter\.fn/],
    [
      'a field of the record in an operator of a stored value',
      () => update('users').set({ body: filter.expr('add', [filter.ref('age'), 1]) }),
      '$.batch.queries._.set.body.$expr.args[0].$ref',
      /argument of filter\.fn/,
    ],
    [
      'an expression in the key of a page',
      () => Query.from('users').orderByAsc('n').after([filter.fn('NOW') as never]),
      '$.batch.queries._.pagination.key[0]',
      /not an expression/,
    ],
    [
      'an expression in the arguments of an index',
      () => functionalIndex('by_n', 'users', ['n'], 'mod', { args: [filter.fn('NOW') as never] }),
      '$.batch.queries._.functional_args[0]',
      /not an expression/,
    ],
    ['a field without a name', () => body({ '': 1 }), `${STORED}[""]`, /no field can have this name/],
    ['a field named *', () => body({ '*': 1 }), `${STORED}["*"]`, /no field can have this name/],
    ['a field with a NUL', () => body({ 'a\0': 1 }), `${STORED}["a\\u0000"]`, /no field can have this name/],
    ['a name beyond 256 bytes', () => body({ ['ж'.repeat(129)]: 1 }), `${STORED}["${'ж'.repeat(64)}..."]`, /256 bytes/],
    ['a fraction for an integer', () => Query.from('users').limit(1.5), '$.batch.queries._.pagination.limit', /unsigned integer/],
    ['a negative number', () => Query.from('users').offset(-1), '$.batch.queries._.pagination.offset', /unsigned integer/],
    ['a number for a field', () => Query.from('users').where(filter.exists([7 as never])),
      '$.batch.queries._.where.field[0]', /not by a number/],
    ['an alias that is a number', () => Batch.create().add('7', Query.from('users')), '$.batch.queries.7', /slot/],
    [
      'a binding that is a number',
      () => Batch.create().subBatch('inner', Batch.create().add('a', Query.from('users')), { bind: { 0: 1 } }),
      '$.batch.queries.inner.bind.0',
      /slot/,
    ],
    [
      'a loop whose binding is a number',
      () => Batch.create().forEach('loop', [1], '0', Batch.create().add('a', Query.from('users'))),
      '$.batch.queries.loop.bind_row',
      /slot/,
    ],
    ['a batch without an id', () => Batch.create(null).add('a', Query.from('users')), '$.batch.id', /unsigned integer or a text/],
    ['a batch with a negative id', () => Batch.create(-1).add('a', Query.from('users')), '$.batch.id', /unsigned integer/],
  ])('%s', (_, build, place, reason) => {
    const refusal = refusalOf(() => toNamedRequest(build(), { db: 'app' }));
    expect(refusal.place).toBe(place);
    expect(refusal.reason).toMatch(reason);
    expect(refusal.message).toBe(`${place}: ${refusal.reason}`);
    expect(refusal).toMatchObject({ code: 'named_form', retryable: false, unknownOutcome: false });
    // Nothing was sent.
    expect(isOutcomeUnknown(refusal)).toBe(false);
  });
});

describe('refused in a request', () => {
  it.each<[what: string, named: () => NamedRequest, place: string]>([
    ['a name nobody knows', () => toNamedRequest({ op: 'pong' } as never), '$.op'],
    ['a handle that has lost digits', () => toNamedRequest(dbRequest.txRollback('app', 2 ** 60)), '$.tx_handle'],
    ['a handle beyond u64', () => toNamedRequest(dbRequest.txRollback('app', 1n << 64n)), '$.tx_handle'],
    // The types do not allow these two.
    ['a batch without a database', () => toNamedRequest(Query.from('users') as never), '$.db'],
    ['a second database', () => toNamedRequest(createCursor('app', Query.from('users'), 5), { db: 'other' } as never), '$.db'],
  ])('%s', (_, named, place) => {
    expect(refusalOf(named).place).toBe(place);
  });
});

/** Rows a program can build; the others are wrong as JSON, or as references the server resolves. */
const BUILDABLE = [
  'negative number for an unsigned one',
  'fraction for an integer',
  'batch with a negative id',
  'alias that is a number',
  'alias given twice',
  'number for a field',
  'field id',
  'field id in a path of names',
  'stored integer beyond 64 bits',
  'stored NaN',
  'stored infinity',
  'stored negative infinity',
  'stored set',
  'field of the record in an operand',
  'literal of a call beyond i64',
  'binding that is a number',
];

describe('refused by every reader', () => {
  interface Row {
    readonly name: string;
    readonly kind: string;
    readonly named: unknown;
    readonly place: string;
  }
  const file = new URL(
    '../../../../../../../../docs/guide-docs/client-server-protocol-spec/named_vectors.json',
    import.meta.url,
  );
  const { vectors } = JSON.parse(readFileSync(file, 'utf8')) as { vectors: Row[] };

  it.each(BUILDABLE)('%s', (name) => {
    const row = vectors.find((vector) => vector.kind === 'refused' && vector.name === `refused ${name}`);
    if (row === undefined) throw new Error(`the vectors have no row "refused ${name}"`);
    const request = untag(row.named, 'form') as RootRequest;
    expect(refusalOf(() => toNamedRequest(request)).place).toBe(row.place);
  });
});
