import { filter } from '../../../../../../builders/read/filter.js';
import { Query } from '../../../../../../builders/read/query.js';
import { insert, update, upsert } from '../../../../../../builders/write/write.js';
import { execute as a } from '../../fixtures.js';
import type { NamedCase } from '../build-row.js';

const unusual = {
  '$i64': 'ordinary user data',
  '$u64': 'ordinary user data',
  nested: { '$bin': 'also ordinary data' },
};

/** End-to-end request fixtures spanning the generated value-tag families. */
export const values: readonly NamedCase[] = Object.freeze([
  {
    name: 'value-integer-boundaries',
    covers: ['value:null', 'value:bool', 'value:int', 'value:i64', 'value:u64', 'value:array'],
    request: () => a({
      a: insert('numbers', [
        { empty: null, enabled: true, label: 'integer boundaries', samples: [1, false, 'x'] },
        { min_i64: -(1n << 63n), max_i64: (1n << 63n) - 1n },
        { just_below_safe: Number.MAX_SAFE_INTEGER, just_above_safe: (1n << 53n) + 1n },
        { max_u64: (1n << 64n) - 1n },
      ]),
    }),
    dictionary: 'full',
  },
  {
    name: 'value-i128-filter-boundary',
    covers: ['value:big'],
    request: () => a({
      a: Query.from('numbers').where(filter.eq('wide', ((1n << 64n) + 1n) as never)).build(),
    }),
    }),
    dictionary: 'full',
  },
  {
    name: 'value-decimal-text',
    covers: ['value:string'],
    request: () => a({
      a: upsert('amounts', { key: 'precision' }, {
        exact_decimal_text: '12345678901234567890.00100',
      }),
    }),
    dictionary: 'full',
  },
  {
    name: 'value-binary-and-array',
    covers: ['value:bin', 'value:array'],
    request: () => a({
      a: insert('collections', [{
        binary: new Uint8Array([0, 1, 127, 128, 255]),
        members: ['alpha', 7, 9],
      }]),
    }),
    dictionary: 'full',
  },
  {
    name: 'value-f64-finite',
    covers: ['value:f64'],
    request: () => a({
      a: update('measurements').set({
        fraction: 1.25,
      }).build(),
    }),
    dictionary: 'full',
  },
  {
    name: 'value-f64-negative-zero',
    covers: ['value:f64'],
    request: () => a({
      a: insert('measurements', [{
        negative_zero: -0,
      }]),
    }),
    dictionary: 'full',
  },
  {
    name: 'value-record-identifier',
    covers: ['value:record-id'],
    request: () => a({
      a: Query.from('records').orderByAsc('score').after([1], 2, '8DfbjXLth7APvt3qQPgtf').build(),
    }),
    dictionary: 'full',
  },
  {
    name: 'value-tag-like-user-maps',
    covers: ['value:map', 'value:tag-collision'],
    request: () => a({
      a: insert('documents', [{ literal: unusual, singleton: { '$map': { '$f64': 'NaN' } } }]),
    }),
    dictionary: 'full',
  },
  {
    name: 'value-expression-position',
    covers: ['value:expression', 'value:map'],
    request: () => a({
      a: Query.from('measurements').where(filter.eq('reading', filter.fn('math/abs', [-1]))).build(),
    }),
    dictionary: 'full',
  },
  {
    name: 'value-function-tag-vs-expression',
    covers: ['value:expression', 'value:map'],
    request: () => a({
      a: insert('functions', [{
        literal: { '$fn': 'NOW' },
        computed: filter.fn('NOW'),
      }]),
    }),
    dictionary: 'full',
  },
]);
