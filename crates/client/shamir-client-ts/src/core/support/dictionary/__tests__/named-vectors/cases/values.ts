/** Stored data with its edges, by both ways the client writes it: rows, and `set` / `value`. */

import { migrationFloat as float } from '../../../../../builders/admin/schema-migration/model/float.js';
import { filter } from '../../../../../builders/read/filter.js';
import { insert, update } from '../../../../../builders/write/write.js';
import type { WriteValue } from '../../../../../types/write/write.js';
import type { NamedCase } from '../build-row.js';
import { bytes, operation } from '../support/requests.js';

/** The public types of a record have no bytes, the lowering takes them. */
const asValue = (value: Uint8Array): WriteValue => value as unknown as WriteValue;

interface Stored {
  readonly name: string;
  readonly variants: readonly string[];
  readonly value: () => WriteValue;
}

const STORED: readonly Stored[] = [
  { name: 'null', variants: ['Null'], value: () => null },
  { name: 'booleans', variants: ['Bool', 'Array'], value: () => [true, false] },
  {
    name: 'integers',
    variants: ['Int'],
    value: () => [0, -1, 127, 128, 255, 256, 65_536, -129, -32_769, Number.MAX_SAFE_INTEGER, Number.MIN_SAFE_INTEGER],
  },
  {
    name: 'integers beyond 2^53',
    variants: ['Int'],
    value: () => [1n << 53n, -(1n << 53n), (1n << 53n) + 1n, (1n << 63n) - 1n, -(1n << 63n)],
  },
  { name: 'integers beyond i64', variants: ['Uint'], value: () => [1n << 63n, (1n << 64n) - 1n] },
  { name: 'a small bigint', variants: ['Int'], value: () => 5n },
  { name: 'floats', variants: ['Float'], value: () => [1.25, -0.1, 1e-7, 5e-324, 123_456.789] },
  { name: 'floats given as such', variants: ['Float'], value: () => [float(5), float(-0), float(1e300)] },
  { name: 'texts', variants: ['String'], value: () => ['', 'Ада "Ada" \\ \n \u0000 \u{1f600}', 'x'.repeat(300)] },
  // TypeScript has no type for a decimal: its exact text is what every client sends.
  { name: 'the text of a decimal', variants: ['String'], value: () => '12345678901234567890.00100' },
  { name: 'bytes', variants: ['Binary'], value: () => [asValue(new Uint8Array()), asValue(bytes(5, 250))] },
  { name: 'an empty list and an empty map', variants: ['Array', 'Map'], value: () => [[], {}] },
  {
    name: 'nested maps',
    variants: ['Map'],
    value: () => ({ address: { city: 'Z', zip: [1, { id: 2 }] }, 42: 'a name, not an id' }),
  },
  {
    name: 'maps that look like tags',
    variants: ['Map'],
    // A map with a second key needs no `$map`.
    value: () => [
      { $i64: 'no tag' } as WriteValue, { $i64: 'no tag', id: 1 } as WriteValue, { $i64: { $i64: null } } as WriteValue,
    ],
  },
  {
    name: 'computed values',
    variants: ['Executable'],
    value: () => ({
      created_at: filter.fn('NOW'),
      name: filter.fn('strings/concat', [filter.ref('email'), filter.ref(['address', 'city']), 'x', 1.5, null]),
      score: filter.expr('add', [1, filter.expr('neg', [2])]),
      tags: [filter.cond(filter.valueGt(2, 1), 'yes', 'no')],
    }),
  },
];

const updated = ({ name, variants, value }: Stored): NamedCase =>
  operation('update', () => update('users').set({ body: value() }).build(), {
    name: `update to ${name}`, covers: variants.map((variant) => `DVal:${variant}`),
  });

const inserted = ({ name, variants, value }: Stored): NamedCase =>
  operation('insert_into', () => insert('users', { body: value() }), {
    name: `insert ${name}`, covers: variants.map((variant) => `DVal:${variant}`),
  });

export const values: readonly NamedCase[] = [
  ...STORED.flatMap((stored) => [inserted(stored), updated(stored)]),
  // `$ref` alone is data to the client; the server takes the name in no new record.
  updated({
    name: 'a map with the key $ref',
    variants: ['Map'],
    value: () => ({ $ref: 'no field' }) as unknown as WriteValue,
  }),
];
