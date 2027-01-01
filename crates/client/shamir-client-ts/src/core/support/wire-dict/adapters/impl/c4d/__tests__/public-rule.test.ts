/** A schema rule that was read can be set again: the same bytes, with field names inside. */

import { describe, expect, it } from 'vitest';
import { migrationFloat as float } from '../../../../../../builders/admin/schema-migration/model/float.js';
import { field, getTableSchema, setTableSchema } from '../../../../../../builders/ddl/index.js';
import { filter } from '../../../../../../builders/read/filter.js';
import type { FieldRuleDto } from '../../../../../../types/schema/ddl.js';
import { cacheWith, encode, execute, fakeServer, wire } from '../../../../../dictionary/numeric/__tests__/fixtures.js';
import { NumericSession } from '../../../../../dictionary/numeric/session.js';

const NAMES = ['age', 'name', 'address', 'city', 'tags'];

const setting = (rules: readonly FieldRuleDto[]): object => execute({ s: setTableSchema('users', [...rules]) });

const bytesOf = (rules: readonly FieldRuleDto[]): string =>
  Buffer.from(encode(setting(rules), cacheWith(NAMES))).toString('hex');

/** The rules as the codec reads them out of the bytes that set them. */
const stored = (rules: readonly FieldRuleDto[]): unknown =>
  wire(setting(rules), cacheWith(NAMES))['batch'].queries['0'].op.schema;

/** What the caller of `getTableSchema` gets for the stored `schema`. */
async function read(schema: unknown): Promise<FieldRuleDto[]> {
  const session = new NumericSession(cacheWith(NAMES), fakeServer(NAMES));
  const receipt = { typedReply: 18, schemaTag: 55, table: 'users', repo: 'main', schema_version: 1n, schema };
  const reply = await session.send(execute({ g: getTableSchema('users') }), async () => ({
    kind: 'batch', response: { id: 0, results: { g: { records: [receipt] } }, execution_plan: [] },
  }));
  return (reply as any).response.results['g'].records[0].schema;
}

const conditions = [
  filter.eq('age', 18), filter.in_(['address', 'city'], ['a', float(2)]), filter.ilike('name', 'a%'),
  filter.between('age', 1, float(2)), filter.not(filter.isNull('tags')), filter.valueGt(filter.ref('age'), 1),
  filter.fts('name', 'ann', 'or'), filter.vectorSimilarity('tags', [0.5, 1], 3, { oversample: 1.5 }),
  filter.computed('math/abs', 'age', 'gt', 1, [filter.ref('age')]),
  filter.or([filter.fieldEq('age', filter.ref('tags')), filter.exists(['address', 'city'])]),
];

const defaults: Readonly<Record<string, FieldRuleDto['default']>> = {
  null: null,
  'an integer': 5,
  'an integer beyond 2^53': (1n << 63n) - 1n,
  // Red before: read as 5, and set again as an integer.
  'a whole float': float(5),
  'the float -0': float(-0),
  'a float': 0.5,
  bytes: filter.bin([1, 2]) as never,
  // Red before: the members of a list and the parts of an expression came in the form of the codec.
  'a list': [1, 'a', null, float(2), [true, 2.5]],
  'a function by its name': filter.fn('NOW'),
  'a function of a field': filter.fn('math/abs', [filter.ref('age')]),
  'a function without arguments': filter.fn('random', []),
  'a nested field': filter.ref(['address', 'city']),
  arithmetic: filter.expr('add', [filter.ref('age'), float(1), filter.expr('mul', [2, 3])]),
  'a list with an expression': [filter.fn('NOW'), filter.ref('age')] as never,
  'a choice': filter.cond(filter.and(conditions), filter.ref(['address', 'city']), null),
};

describe('a rule that was read', () => {
  it.each(Object.entries(defaults))('is set again with the default it had: %s', async (_, value) => {
    const rule = field(['name']).any().default(value!).build();
    const [again] = await read(stored([rule]));
    expect(again!.default).toEqual(rule.default);
    expect(bytesOf([again!])).toBe(bytesOf([rule]));
  });

  it('is set again with everything else it had', async () => {
    const rules = [
      field(['age']).f64().required().min(float(0)).max(150).build(),
      // Red before: a map in `one_of` could not be read, and a float in it was `{ f64: … }`.
      field(['address']).map().oneOf([{ city: 'a', tags: [float(1), { age: 2 }] }, null]).build(),
      field(['tags']).list().arrayOf('int').len(3).oneOf([5, float(5), 0.5, 'x', (1n << 64n) - 1n]).build(),
      field(['address', 'city']).string().nullable().maxLen(9).minLen(1).compare(['name'], '!=').unique().build(),
      field(['name']).string().foreignKey('people', 'name').format('email').scalar('is_ok').build(),
      field(['name']).int().unsigned().autoNow().autoNowAdd().build(),
    ];
    const again = await read(stored(rules));
    expect(again).toMatchObject([
      { path: ['age'], min: float(0), max: 150 },
      { one_of: [{ city: 'a', tags: [float(1), { age: 2 }] }, null] },
      { one_of: [5, float(5), 0.5, 'x', (1n << 64n) - 1n] },
      { path: ['address', 'city'], compare: { other: ['name'], op: '!=' } },
      { foreign_key: { ref_table: 'people', ref_field: 'name' } },
      { auto_now: true, auto_now_add: true },
    ]);
    expect(bytesOf(again)).toBe(bytesOf(rules));
  });

  it('says which part of it has no form, and is refused with it', async () => {
    const parts: readonly [part: object, mark: string][] = [
      [{ variant: 'QueryRef', op: 5n, steps: [] }, 'query'],
      [{ variant: 'Param', slot: 0n }, 'param'],
      [{ variant: 'LiteralKey', key: 1n }, 'key'],
      [{ variant: 'Navigation', steps: [] }, 'path'],
      [{ variant: 'Reactive', field: 1 }, 'event'],
    ];
    for (const [part, mark] of parts) {
      const [rule] = await read([{
        path: [1], type: 'any', default: { variant: 'FnCall', call: { variant: 'Complex', name: 'f', args: [part] } },
      }]);
      expect(rule!.default).toEqual({ $fn: { name: 'f', args: [{ $unnamed: mark }] } });
      expect(() => bytesOf([rule!])).toThrow(/object literal/);
    }
  });
});
