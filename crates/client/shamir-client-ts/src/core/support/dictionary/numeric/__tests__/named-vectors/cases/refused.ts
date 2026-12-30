import type { NamedCase } from '../build-row.js';
import { insert } from '../../../../../../builders/write/write.js';
import { Query } from '../../../../../../builders/read/query.js';
import { execute } from '../../fixtures.js';

/** Named requests that must be refused before they can become valid wire frames. */
export const refused: readonly NamedCase[] = [
  {
    name: 'refuse-root-unknown-member',
    covers: ['root:tx_rollback', 'refusal:unknown-member'],
    request: () => ({ op: 'tx_rollback', db: 'app', tx_handle: 41, surprise: true }),
  },
  {
    name: 'refuse-root-missing-member',
    covers: ['root:tx_rollback', 'refusal:missing-member'],
    request: () => ({ op: 'tx_rollback', db: 'app' }),
  },
  {
    name: 'refuse-number-for-name',
    covers: ['op:read', 'refusal:number-for-name'],
    dictionary: 'full',
    request: () => execute({ read: Query.from(7 as never).build() }),
  },
  {
    name: 'refuse-unknown-operator',
    covers: ['op:write', 'refusal:unknown-operator'],
    // Deliberately raw: there is no public builder for an undeclared BatchOp.
    request: () => execute({ bad: { unknown_operator: true } }),
  },
  {
    name: 'refuse-wrong-tag-content',
    covers: ['op:write', 'refusal:wrong-tag-content'],
    dictionary: 'full',
    // `$i64` is a named-vector JSON tag, not an ordinary number-valued tag.
    request: () => execute({ add: insert('people', { age: { '$i64': 5 } }) }),
  },
  {
    name: 'refuse-two-ops-in-entry',
    covers: ['op:write', 'refusal:two-ops-in-entry'],
    // The conflicting discriminators are the wire shape under test.
    request: () => execute({ bad: { from: 'people', insert_into: 'people', values: [] } }),
  },
  {
    name: 'refuse-expression-in-data-position',
    covers: ['op:write', 'refusal:expression-in-data'],
    dictionary: 'full',
    // An unbranded `$fn` record is data-shaped JSON, not a builder expression.
    request: () => execute({ add: insert('people', { age: { '$fn': 'NOW' } as never }) }),
  },
  {
    name: 'refuse-root-wrong-tag-type',
    covers: ['root:tx_rollback', 'refusal:wrong-tag'],
    // A numeric value cannot serve as the DbRequest's string `op` discriminator.
    request: () => ({ op: 7, db: 'app', tx_handle: 41 }),
  },
  {
    name: 'refuse-invalid-i64-decimal',
    covers: ['op:write', 'refusal:invalid-decimal-tag'],
    dictionary: 'full',
    request: () => execute({ add: insert('people', { age: { '$i64': '05' } as never }) }),
  },
  ...(['NaN', 'Infinity', '-Infinity'] as const).map((value) => ({
    name: `refuse-f64-${value.toLowerCase().replace('-', 'negative-')}`,
    covers: ['op:write', 'refusal:non-finite-f64'],
    dictionary: 'full' as const,
    request: () => execute({ add: insert('people', { age: { '$f64': value } as never }) }),
  })),
];

/** Named path at which each intentionally malformed request is refused. */
export const refusalDetails: Record<string, { place: string; ts?: false }> = {
  'refuse-root-unknown-member': { place: '$.surprise' },
  'refuse-root-missing-member': { place: '$.tx_handle' },
  'refuse-number-for-name': { place: '$.batch.queries.read.from' },
  'refuse-unknown-operator': { place: '$.batch.queries.bad' },
  'refuse-wrong-tag-content': { place: '$.batch.queries.add.values[0].age', ts: false },
  'refuse-two-ops-in-entry': { place: '$.batch.queries.bad' },
  'refuse-expression-in-data-position': { place: '$.batch.queries.add.values[0].age', ts: false },
  'refuse-root-wrong-tag-type': { place: '$.op' },
  'refuse-invalid-i64-decimal': { place: '$.batch.queries.add.values[0].age', ts: false },
  'refuse-f64-nan': { place: '$.batch.queries.add.values[0].age' },
  'refuse-f64-infinity': { place: '$.batch.queries.add.values[0].age' },
  'refuse-f64-negative-infinity': { place: '$.batch.queries.add.values[0].age' },
};
