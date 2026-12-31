/**
 * What the named form can say and the TypeScript client cannot send. No vector
 * holds these; the corpus test proves each entry, so a stale one fails.
 */

import { migrationDdl, schemaMigration } from '../../../../../builders/admin/schema-migration/model/index.js';
import {
  applicationSchemaPlan, schemaMigrationSubmission,
} from '../../../../../builders/admin/schema-migration/wire.js';
import { createDb, functionalIndex } from '../../../../../builders/ddl/index.js';
import { filter } from '../../../../../builders/read/filter.js';
import { Query } from '../../../../../builders/read/query.js';
import { Batch } from '../../../../../builders/write/batch.js';
import { insert, update } from '../../../../../builders/write/write.js';
import type { WriteValue } from '../../../../../types/write/write.js';
import { untag } from '../tags.js';
import { alone, executing, RECORD_ID } from './requests.js';

export interface Unsendable {
  readonly what: string;
  readonly reason: string;
  /** The nearest thing an application can write. */
  readonly attempt: () => object;
  /** What the client sends for it; it refuses the attempt when this is left out. */
  readonly becomes?: () => object;
}

const stored = (value: unknown): object => alone(insert('users', { body: value as WriteValue }));
// The server stores the name of an expression by an update only.
const updated = (value: unknown): object => alone(update('users').set({ body: value as WriteValue }).build());

const LOOKS_LIKE_AN_EXPRESSION = 'a map with a key such as $fn is taken for an expression that came from outside';
const NAMES_STAY_TEXTS = 'the lowering does not translate the keys of maps here, and the wire takes ids only';

export const UNSENDABLE: readonly Unsendable[] = [
  {
    what: 'a float as the number 5.0',
    reason: 'JavaScript has one kind of number: 5.0 is 5, and the client writes the integer; float(5) is the float',
    attempt: () => stored(5.0),
    becomes: () => stored(5n),
  },
  {
    what: 'the negative zero as the number -0',
    reason: '-0 passes for an integer and is written as the integer 0; float(-0) keeps it',
    attempt: () => stored(-0),
    becomes: () => stored(0),
  },
  {
    what: 'a float as the number 1e300',
    reason: 'the client takes it for an integer that has lost digits; float(1e300) is the float',
    attempt: () => stored(1e300),
  },
  {
    what: 'a decimal as such, {"$dec": "0.10"}',
    reason: 'there is no type for it; the application writes the text, and the named form sends the same bytes',
    attempt: () => stored('0.10'),
    becomes: () => untag(stored({ $dec: '0.10' }), 'form') as object,
  },
  {
    what: 'stored data with one key of an expression, {"$map": {"$fn": "NOW"}}',
    reason: LOOKS_LIKE_AN_EXPRESSION,
    attempt: () => updated({ $fn: 'NOW' }),
  },
  {
    what: 'stored data with such a key beside others, {"$map": {"$query": "adults", "path": "[0].name"}}',
    reason: LOOKS_LIKE_AN_EXPRESSION,
    attempt: () => updated({ $query: 'adults', path: '[0].name' }),
  },
  {
    what: 'an integer below i64 to compare with, {"$big": "-9223372036854775809"}',
    reason: 'only integers above i64 become texts in a filter; the named form does it on both sides',
    attempt: () => alone(Query.from('users').where(filter.eq('age', -(1n << 63n) - 1n)).build()),
  },
  {
    what: 'a map in the key of a page',
    reason: NAMES_STAY_TEXTS,
    attempt: () => alone(Query.from('users').orderByAsc('body').after([{ id: 1 }]).build()),
  },
  {
    what: 'a map in `functional_args`',
    reason: NAMES_STAY_TEXTS,
    attempt: () => alone(functionalIndex('by_body', 'users', ['body'], 'mod', { args: [{ id: 1 }] })),
  },
  {
    what: 'a condition on a field beside an operation without a repository',
    reason: 'the batch declares no repository then, so the field name has no dictionary; the named form takes `main`',
    attempt: () => executing(Batch.create().add('a', createDb('archive'), { when: filter.eq('age', 1) })),
  },
  {
    what: 'field names in the steps of a migration',
    reason: 'the migration client resolves them itself, so the object an application sends has ids',
    attempt: () => alone(applicationSchemaPlan(
      { database_identity: RECORD_ID },
      { ordinal: 0, checksum: new Array<number>(32).fill(0) },
      [schemaMigrationSubmission(
        schemaMigration('m1', 1, 'first', [migrationDdl.createIndex('by_age', 'users', [['age']])]),
        new Uint8Array(32),
      )],
    )),
  },
];
