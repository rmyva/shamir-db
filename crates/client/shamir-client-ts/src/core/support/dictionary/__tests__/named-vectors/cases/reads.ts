/** Filters, expressions, references, columns, groups, order, pages and time. */

import { migrationFloat as float } from '../../../../../builders/admin/schema-migration/model/float.js';
import { filter } from '../../../../../builders/read/filter.js';
import { Query } from '../../../../../builders/read/query.js';
import * as select from '../../../../../builders/read/select.js';
import { Batch } from '../../../../../builders/write/batch.js';
import type { ExprOp, Filter, FilterValue } from '../../../../../types/read/filter.js';
import type { SelectItem } from '../../../../../types/read/query.js';
import type { NamedCase } from '../build-row.js';
import { alone, bytes, executing, RECORD_ID } from '../support/requests.js';

const { selectExpr } = select;

const users = (): Query => Query.from('users');

function read(name: string, covers: readonly string[], build: () => Query): NamedCase {
  return { name: `read ${name}`, covers: ['BatchOp:from', ...covers], request: () => alone(build().build()) };
}

const where = (name: string, covers: readonly string[], build: () => Filter): NamedCase =>
  read(name, covers, () => users().where(build()));

/** The lowering takes the record id as a field; the public types have only names. */
const RECORD_IDENTITY = { identity: true } as never;

const filters: readonly NamedCase[] = [
  where('eq', ['Filter:eq', 'FieldTarget:Source'], () => filter.eq('age', 30)),
  where('ne', ['Filter:ne'], () => filter.ne(['address', 'city'], 'Z')),
  where('gt', ['Filter:gt'], () => filter.gt('age', 18)),
  where('gte', ['Filter:gte'], () => filter.gte('age', 18)),
  where('lt', ['Filter:lt'], () => filter.lt('age', 90)),
  where('lte', ['Filter:lte'], () => filter.lte('age', 90)),
  where('in', ['Filter:in'], () => filter.in_('age', [18, 30, 42])),
  where('not_in', ['Filter:not_in'], () => filter.notIn('age', [0, 1])),
  where('like', ['Filter:like'], () => filter.like('name', 'A%')),
  where('i_like', ['Filter:i_like'], () => filter.ilike('name', 'a%')),
  where('regex', ['Filter:regex'], () => filter.regex('name', '^[A-Z]')),
  where('is_null', ['Filter:is_null'], () => filter.isNull('name')),
  where('is_not_null', ['Filter:is_not_null'], () => filter.isNotNull('name')),
  where('exists', ['Filter:exists'], () => filter.exists('name')),
  where('not_exists', ['Filter:not_exists'], () => filter.notExists('email')),
  where('the record id', ['Filter:exists', 'FieldTarget:RecordIdentity'], () => filter.exists(RECORD_IDENTITY)),
  where('contains', ['Filter:contains'], () => filter.contains('tags', 'blue')),
  where('contains_any', ['Filter:contains_any'], () => filter.containsAny('tags', ['blue', 'green'])),
  where('contains_all', ['Filter:contains_all'], () => filter.containsAll('tags', ['blue', 'green'])),
  where('between', ['Filter:between'], () => filter.between('age', 18, 65)),
  where('fts', ['Filter:fts'], () => filter.fts('body', 'red fox', 'or')),
  // The lowering has `limit`, the public type does not.
  where('fts with a limit', ['Filter:fts'], () => ({ ...filter.fts('body', 'red fox'), limit: 5 }) as unknown as Filter),
  where('vector_similarity', ['Filter:vector_similarity'], () =>
    filter.vectorSimilarity('embedding', [0.1, 1, -2.5], 5, { efSearch: 64, oversample: 2 })),
  where('vector_similarity of floats that look like integers', ['Filter:vector_similarity'], () =>
    filter.vectorSimilarity('embedding', [1, 2 ** 60, -0], 5)),
  where('computed', ['Filter:computed'], () => filter.computed('mod', 'age', 'eq', 1, [2])),
  where('field', ['Filter:field'], () => filter.fieldEq('name', filter.ref('email'))),
  where('and, or, not', ['Filter:and', 'Filter:or', 'Filter:not'], () => filter.and(
    filter.or(filter.eq('age', 30), filter.eq('age', 31)),
    filter.not(filter.isNull('name')),
  )),
  ...([
    ['eq', filter.valueEq], ['ne', filter.valueNe], ['gt', filter.valueGt],
    ['gte', filter.valueGte], ['lt', filter.valueLt], ['lte', filter.valueLte],
  ] as const).map(([cmp, compare]) =>
    where(`value_compare ${cmp}`, ['Filter:value_compare', `ValueCompareOp:${cmp}`], () => compare(1, 2))),
];

const literal = (name: string, variant: string, value: FilterValue): NamedCase =>
  where(`literal ${name}`, [`FilterValue:${variant}`], () => filter.eq('score', value));

const literals: readonly NamedCase[] = [
  literal('null', 'Null', null),
  literal('bool', 'Bool', true),
  literal('int', 'Int', Number.MAX_SAFE_INTEGER),
  literal('int beyond 2^53', 'Int', -(1n << 53n)),
  literal('least i64', 'Int', -(1n << 63n)),
  literal('float', 'Float', 1.25),
  literal('whole float', 'Float', float(5)),
  literal('bytes', 'Binary', bytes(3)),
  literal('text', 'String', 'Ada'),
  literal('list', 'Array', [null, true, 3, [1.5]]),
  // A filter has no unsigned literal: the bytes hold the decimal text, compared by value.
  literal('text of the greatest u64', 'String', (1n << 64n) - 1n),
  literal('text of an integer beyond 64 bits', 'String', (1n << 64n) + 1n),
];

const UNARY: ReadonlySet<ExprOp> = new Set<ExprOp>(['neg', 'lower', 'upper', 'trim', 'length', 'not']);
const EXPR_OPS: readonly ExprOp[] = [
  'add', 'sub', 'mul', 'div', 'mod', 'neg', 'concat', 'lower', 'upper', 'trim', 'length', 'and', 'or', 'not',
  'eq', 'ne', 'gt', 'gte', 'lt', 'lte',
];

const expressions: readonly NamedCase[] = [
  where('$ref', ['FilterValue:FieldRef'], () => filter.eq('age', filter.ref(['address', 'zip']))),
  where('$fn', ['FilterValue:FnCall', 'FnCall:Simple'], () => filter.lt('created_at', filter.fn('NOW'))),
  where('$fn with arguments', ['FilterValue:FnCall', 'FnCall:Complex'], () =>
    filter.eq('name', filter.fn('strings/concat', ['A', filter.ref('email'), filter.fn('NOW')]))),
  ...EXPR_OPS.map((op) => where(`$expr ${op}`, ['FilterValue:Expr', `FilterExprOp:${op}`], () =>
    filter.eq('score', filter.expr(op, UNARY.has(op) ? [filter.ref('age')] : [filter.ref('age'), 2])))),
  where('$cond', ['FilterValue:Cond'], () =>
    filter.eq('score', filter.cond(filter.gte('age', 65), 'senior', filter.cond(filter.gte('age', 18), 'adult', null)))),
];

/** `source` read by `reader`, whose filter compares `age` with a path into it. */
const reference = (name: string, steps: readonly string[], source: () => Query, path?: string): NamedCase => ({
  name: `read $query ${name}`,
  covers: ['FilterValue:QueryRef', ...steps.map((step) => `NavStep:${step}`)],
  request: () => executing(Batch.create()
    .add('source', source())
    .add('reader', users().where(filter.eq('age', filter.queryRef('@source', path))))),
});

const inner = (): Batch => Batch.create().add('found', users().where(filter.gte('age', filter.param('least'))));

const references: readonly NamedCase[] = [
  {
    name: 'read grouped city keys under distinct aliases',
    covers: ['BatchOp:from', 'FilterValue:QueryRef', 'NavStep:All', 'NavStep:ProjectedColumn'],
    dictionary: 'empty',
    request: () => executing(Batch.create()
      .add('grouped', users().select([
        select.field(['home', 'city'], 'home_city'),
        select.field(['work', 'city'], 'work_city'),
        select.countAll(),
      ]).groupBy(['home', 'city'], ['work', 'city']))
      .add('home', users().where(filter.eq('city', filter.queryRef('grouped', '[].home_city'))))
      .add('work', users().where(filter.eq('city', filter.queryRef('grouped', '[].work_city'))))),
  },
  reference('of a field of a row', ['Index', 'Field'], users, '[0].age'),
  reference('of a column', ['All', 'ProjectedColumn'], () => users().select([select.field('age', 'years')]), '[].years'),
  reference('of the record ids', ['All', 'Identity'], users, '[]._id'),
  reference('of the number of records', ['Count'], users, 'count'),
  reference('of records by their long name', ['Index', 'Field'], users, 'records[1].score'),
  reference('of everything', [], users),
  reference('of another repository', ['Field'], () => Query.withRepo('second', 'users'), '[0].age'),
  {
    name: 'read $query into a nested batch',
    covers: ['BatchOp:batch', 'NavStep:NestedResult', 'FilterValue:Param'],
    request: () => executing(Batch.create()
      .subBatch('nested', inner(), { bind: { least: 18 } })
      .add('reader', users().where(filter.eq('age', filter.queryRef('nested', 'found[0].age'))))),
  },
  {
    name: 'read $query into a loop',
    covers: ['BatchOp:for_each', 'NavStep:NestedResult', 'NavStep:Count'],
    request: () => executing(Batch.create()
      .forEach('loop', [18, 65], 'least', inner())
      .add('reader', users().where(filter.eq('age', filter.queryRef('loop', '[1].found.count'))))),
  },
];

const columns = (name: string, covers: readonly string[], items: () => SelectItem[]): NamedCase =>
  read(`select ${name}`, covers, () => users().select(items()));

const selections: readonly NamedCase[] = [
  read('select all', ['SelectItem:all'], () => users().selectAll()),
  read('select distinct', ['SelectItem:field'], () => users().select(['name']).distinct()),
  columns('fields', ['SelectItem:field'], () => [
    select.field('age', 'years'), select.field(['address', 'city']), select.field(RECORD_IDENTITY, 'key'),
  ]),
  columns('count_all', ['SelectItem:count_all'], () => [select.countAll()]),
  ...(['count', 'sum', 'avg', 'min', 'max'] as const).map((func) =>
    columns(func, ['SelectItem:aggregate', `AggFunc:${func}`, 'AggregateField:Field'], () => [
      select.aggregate(func, 'age', { alias: `age_${func}`, distinct: func === 'count' }),
    ])),
  columns('an aggregate of the row', ['SelectItem:aggregate', 'AggregateField:All'], () => [select.count()]),
  // The type of a column has `input`, no builder sets it.
  columns('an aggregate of a value', ['SelectItem:aggregate', 'FilterValue:Expr'], () => [
    { ...select.aggregate('max', null), input: filter.expr('add', [filter.ref('age'), 1]) },
  ]),
  columns('an aggregate of the value null', ['SelectItem:aggregate', 'SelectItem:aggregate_fn', 'FilterValue:Null'], () => [
    { ...select.count(), input: null },
    { ...select.aggregateFn('median', null), input: null },
  ]),
  columns('aggregate_fn', ['SelectItem:aggregate_fn'], () => [select.aggregateFn('percentile', 'age', { args: [0.9] })]),
  columns('function', ['SelectItem:function'], () => [
    select.func('strings/upper', [filter.ref('name')], 'loud'), select.func('NOW'),
  ]),
  columns('expr', [
    'SelectItem:expr', 'SelectExpr:add', 'SelectExpr:sub', 'SelectExpr:mul', 'SelectExpr:div', 'SelectExpr:field',
    'SelectExpr:literal', 'SelectExprValue:Int', 'SelectExprValue:Float',
  ], () => [select.expr(selectExpr.add(
    selectExpr.sub(selectExpr.field('age'), selectExpr.literal(1)),
    selectExpr.mul(selectExpr.div(selectExpr.field('total'), selectExpr.literal(3)), selectExpr.literal(1.5)),
  ))]),
  columns('constants', ['SelectExprValue:Null', 'SelectExprValue:Bool', 'SelectExprValue:String'], () => [
    select.expr(selectExpr.literal(null), 'nothing'),
    select.expr(selectExpr.literal(false), 'no'),
    select.expr(selectExpr.literal('text'), 'word'),
  ]),
];

const clauses: readonly NamedCase[] = [
  read('grouped', ['FieldTarget:Output', 'OrderDirection:desc'], () => users()
    .select([select.field(['address', 'city']), select.sum('age'), select.countAll('people')])
    .groupBy(['address', 'city'], 'active')
    .having(filter.gt('sum_age', 20))
    .orderByDesc('people')),
  read('ordered', ['OrderDirection:asc', 'NullsOrder:first', 'NullsOrder:last'], () => users()
    .orderByAsc('name', 'first')
    .orderByDesc(['address', 'zip'], 'last')
    .orderByAsc(RECORD_IDENTITY)),
  read('limit and offset', ['Pagination:LimitOffset'], () => users().limit(10).offset(20)),
  read('page', ['Pagination:Page'], () => users().page(2, 25)),
  read('after a key', ['Pagination:After', 'DVal:Null', 'DVal:Int', 'DVal:Float', 'DVal:String'], () => users()
    .orderByAsc('age')
    .after([30, 'Ada', null, 1.5, (1n << 53n) + 1n], 10, RECORD_ID)),
  read('as of a version', ['Temporal:as_of', 'At:version'], () => users().asOfVersion((1n << 53n) + 1n)),
  read('as of a time', ['Temporal:as_of', 'At:timestamp'], () => users().asOfTimestamp(1_700_000_000_000)),
  read('history', ['Temporal:history', 'At:version', 'At:timestamp'], () => users()
    .history({ from: { version: 10 }, to: { timestamp: 1_700_000_000_000 }, limit: 50, order: 'desc' })),
  read('history of a column', ['Temporal:history'], () => users().select(['age']).history()),
  read('total and versions', [], () => users().where(filter.gte('age', 18)).countTotal().withVersion()),
  read('explain', [], () => users().where(filter.eq('age', 30)).explain()),
];

/** What the replies in `replies.ts` answer. */
const answered: readonly NamedCase[] = [
  read('everything', [], users),
  read('renamed columns', [], () => users().select([select.field('age', 'years'), select.countAll('n')])),
  read('a column named like an expression', [], () => users().select([select.field('body', '$fn')])),
  {
    name: 'read two repositories',
    covers: ['BatchOp:from'],
    request: () => executing(Batch.create('two-repositories')
      .add('here', users().where(filter.eq('age', 1)))
      .add('there', Query.withRepo('second', 'users').where(filter.eq('age', 1)))),
  },
  {
    name: 'read in a nested batch',
    covers: ['BatchOp:batch', 'FilterValue:Param'],
    request: () => executing(Batch.create().subBatch('nested', inner(), { bind: { least: 18 } })),
  },
  {
    name: 'read in a loop',
    covers: ['BatchOp:for_each', 'FilterValue:Param'],
    request: () => executing(Batch.create()
      .add('source', users().select(['age']))
      .forEach('loop', filter.queryRef('source', '[].age'), 'least', inner())),
  },
];

const unknown: readonly NamedCase[] = [
  { ...where('unknown names', ['Filter:eq'], () => filter.eq('never', 7)), dictionary: 'empty' },
  {
    name: 'read unknown names in two repositories',
    covers: ['FilterValue:QueryRef'],
    dictionary: 'empty',
    request: () => executing(Batch.create()
      .add('source', Query.withRepo('second', 'users'))
      .add('reader', users().where(filter.eq(['never', 'deeper'], filter.queryRef('source', '[0].there'))))),
  },
];

export const reads: readonly NamedCase[] = [
  ...filters, ...literals, ...expressions, ...references, ...selections, ...clauses, ...answered, ...unknown,
];
