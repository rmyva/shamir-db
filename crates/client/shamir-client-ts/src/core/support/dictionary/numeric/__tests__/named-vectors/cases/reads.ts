import type { NamedCase } from '../build-row.js';
import { BATCH_OP_VARIANTS } from '../../../../../../support/wire-dict/adapters/c4m/batch-op.js';
import { Batch } from '../../../../../../builders/write/batch.js';
import { Query } from '../../../../../../builders/read/query.js';
import { filter } from '../../../../../../builders/read/filter.js';
import * as select from '../../../../../../builders/read/select.js';
import type { Filter } from '../../../../../../types/read/filter.js';
import { execute } from '../../fixtures.js';
import { encodeDbResponse } from '../../../../../../support/wire-dict/root/response.js';

const batchOpLabel = (wire: string): string => {
  const variant = BATCH_OP_VARIANTS.find(([name]) => name === wire);
  if (variant === undefined) throw new TypeError(`undeclared BatchOp variant: ${wire}`);
  return `op:${variant[0]}`;
};

const read = (query: object): object => execute({ r: query });
const where = (value: Filter): object => read(Query.from('people').where(value).build());

const filters: readonly NamedCase[] = [
  { name: 'filter-eq', covers: [batchOpLabel('from'), 'filter:eq'], request: () => where(filter.eq('age', 30)) },
  { name: 'filter-value-null', covers: [batchOpLabel('from'), 'filter:eq', 'value:Null'], request: () => where(filter.eq('nickname', null)) },
  { name: 'filter-value-bool', covers: [batchOpLabel('from'), 'filter:eq', 'value:Bool'], request: () => where(filter.eq('active', true)) },
  { name: 'filter-value-int', covers: [batchOpLabel('from'), 'filter:eq', 'value:Int'], request: () => where(filter.eq('age', 30)) },
  { name: 'filter-value-float', covers: [batchOpLabel('from'), 'filter:eq', 'value:Float'], request: () => where(filter.eq('score', 1.25)) },
  { name: 'filter-value-binary', covers: [batchOpLabel('from'), 'filter:eq', 'value:Binary'], request: () => where(filter.eq('payload', new Uint8Array([0, 1, 255]))) },
  { name: 'filter-value-string', covers: [batchOpLabel('from'), 'filter:eq', 'value:String'], request: () => where(filter.eq('name', 'Ada')) },
  { name: 'filter-value-array', covers: [batchOpLabel('from'), 'filter:eq', 'value:Array'], request: () => where(filter.eq('tags', [null, true, 3])) },
  { name: 'filter-ne', covers: [batchOpLabel('from'), 'filter:ne'], request: () => where(filter.ne('age', 30)) },
  { name: 'filter-gt', covers: [batchOpLabel('from'), 'filter:gt'], request: () => where(filter.gt('age', 18)) },
  { name: 'filter-gte', covers: [batchOpLabel('from'), 'filter:gte'], request: () => where(filter.gte('age', 18)) },
  { name: 'filter-lt', covers: [batchOpLabel('from'), 'filter:lt'], request: () => where(filter.lt('age', 90)) },
  { name: 'filter-lte', covers: [batchOpLabel('from'), 'filter:lte'], request: () => where(filter.lte('age', 90)) },
  { name: 'filter-in', covers: [batchOpLabel('from'), 'filter:in'], request: () => where(filter.in_('age', [18, 30, 42])) },
  { name: 'filter-not-in', covers: [batchOpLabel('from'), 'filter:not_in'], request: () => where(filter.notIn('age', [0, 1])) },
  { name: 'filter-like', covers: [batchOpLabel('from'), 'filter:like'], request: () => where(filter.like('name', 'A%')) },
  { name: 'filter-ilike', covers: [batchOpLabel('from'), 'filter:i_like'], request: () => where(filter.ilike('name', 'a%')) },
  { name: 'filter-regex', covers: [batchOpLabel('from'), 'filter:regex'], request: () => where(filter.regex('name', '^[A-Z]')) },
  { name: 'filter-is-null', covers: [batchOpLabel('from'), 'filter:is_null'], request: () => where(filter.isNull('name')) },
  { name: 'filter-is-not-null', covers: [batchOpLabel('from'), 'filter:is_not_null'], request: () => where(filter.isNotNull('name')) },
  { name: 'filter-exists', covers: [batchOpLabel('from'), 'filter:exists'], request: () => where(filter.exists('name')) },
  { name: 'filter-not-exists', covers: [batchOpLabel('from'), 'filter:not_exists'], request: () => where(filter.notExists('nickname')) },
  { name: 'filter-contains', covers: [batchOpLabel('from'), 'filter:contains'], request: () => where(filter.contains('tags', 'blue')) },
  { name: 'filter-contains-any', covers: [batchOpLabel('from'), 'filter:contains_any'], request: () => where(filter.containsAny('tags', ['blue', 'green'])) },
  { name: 'filter-contains-all', covers: [batchOpLabel('from'), 'filter:contains_all'], request: () => where(filter.containsAll('tags', ['blue', 'green'])) },
  { name: 'filter-between', covers: [batchOpLabel('from'), 'filter:between'], request: () => where(filter.between('age', 18, 65)) },
  { name: 'filter-fts', covers: [batchOpLabel('from'), 'filter:fts'], request: () => where(filter.fts('name', 'Ada Lovelace', 'and')) },
  { name: 'filter-vector-similarity', covers: [batchOpLabel('from'), 'filter:vector_similarity'], request: () => where(filter.vectorSimilarity('embedding', [0.1, 0.2, 0.3], 5, { efSearch: 64 })) },
  { name: 'filter-computed', covers: [batchOpLabel('from'), 'filter:computed'], request: () => where(filter.computed('lower', 'name', 'eq', 'ada')) },
  { name: 'filter-field-equality', covers: [batchOpLabel('from'), 'filter:field'], request: () => where(filter.fieldEq('name', filter.ref('preferred_name'))) },
  { name: 'filter-value-compare-eq', covers: [batchOpLabel('from'), 'filter:value-compare:eq'], request: () => where(filter.valueEq(1, 1)) },
  { name: 'filter-value-compare-ne', covers: [batchOpLabel('from'), 'filter:value-compare:ne'], request: () => where(filter.valueNe(1, 2)) },
  { name: 'filter-value-compare-gt', covers: [batchOpLabel('from'), 'filter:value-compare:gt'], request: () => where(filter.valueGt(2, 1)) },
  { name: 'filter-value-compare-gte', covers: [batchOpLabel('from'), 'filter:value-compare:gte'], request: () => where(filter.valueGte(2, 2)) },
  { name: 'filter-value-compare-lt', covers: [batchOpLabel('from'), 'filter:value-compare:lt'], request: () => where(filter.valueLt(1, 2)) },
  { name: 'filter-value-compare-lte', covers: [batchOpLabel('from'), 'filter:value-compare:lte'], request: () => where(filter.valueLte(1, 1)) },
  { name: 'filter-and-or-not', covers: [batchOpLabel('from'), 'filter:and', 'filter:or', 'filter:not'], request: () => read(Query.from('people').where(filter.and([filter.or([filter.eq('age', 30), filter.eq('age', 31)]), filter.not(filter.isNull('name'))])).build()) },
];

const expressions: readonly NamedCase[] = [
  { name: 'expr-ref', covers: [batchOpLabel('from'), 'expr:$ref'], request: () => where(filter.eq('age', filter.ref('minimum_age'))) },
  { name: 'expr-fn', covers: [batchOpLabel('from'), 'expr:$fn'], request: () => where(filter.eq('created_at', filter.fn('NOW'))) },
  { name: 'expr-fn-args', covers: [batchOpLabel('from'), 'expr:$fn:args'], request: () => where(filter.eq('name', filter.fn('CONCAT', ['A', 'da']))) },
  { name: 'expr-expression', covers: [batchOpLabel('from'), 'expr:$expr'], request: () => where(filter.eq('score', filter.expr('add', [1, 2]))) },
  { name: 'expr-switch-case', covers: [batchOpLabel('from'), 'expr:$cond', 'filter:switchCase'], request: () => where(filter.eq('tier', filter.switchCase([[filter.gte('age', 65), 'senior'], [filter.gte('age', 18), 'adult']], 'minor'))) },
  { name: 'expr-query-reference', covers: [batchOpLabel('from'), 'expr:$query'], request: () => execute({ source: Query.from('people').select(['age']).build(), matched: Query.from('people').where(filter.eq('age', filter.queryRef('@source', '[0].age'))).build() }) },
];

const selections: readonly NamedCase[] = [
  { name: 'select-all', covers: [batchOpLabel('from'), 'select:all'], request: () => read(Query.from('people').selectAll().build()) },
  { name: 'select-field', covers: [batchOpLabel('from'), 'select:field'], request: () => read(Query.from('people').select([select.field('name')]).build()) },
  { name: 'select-count-all', covers: [batchOpLabel('from'), 'select:count_all'], request: () => read(Query.from('people').select([select.countAll()]).build()) },
  { name: 'select-count', covers: [batchOpLabel('from'), 'select:aggregate', 'agg:count'], request: () => read(Query.from('people').select([select.count('age', { alias: 'age_count', distinct: true })]).build()) },
  { name: 'select-sum', covers: [batchOpLabel('from'), 'select:aggregate', 'agg:sum'], request: () => read(Query.from('people').select([select.sum('age', { alias: 'age_sum' })]).build()) },
  { name: 'select-avg', covers: [batchOpLabel('from'), 'select:aggregate', 'agg:avg'], request: () => read(Query.from('people').select([select.avg('age', { alias: 'age_avg' })]).build()) },
  { name: 'select-min', covers: [batchOpLabel('from'), 'select:aggregate', 'agg:min'], request: () => read(Query.from('people').select([select.min('age', { alias: 'age_min' })]).build()) },
  { name: 'select-max', covers: [batchOpLabel('from'), 'select:aggregate', 'agg:max'], request: () => read(Query.from('people').select([select.max('age', { alias: 'age_max' })]).build()) },
  { name: 'select-aggregate-function', covers: [batchOpLabel('from'), 'select:aggregate-fn'], request: () => read(Query.from('people').select([select.aggregateFn('median', 'age', { alias: 'age_median', args: [] })]).build()) },
  { name: 'select-function', covers: [batchOpLabel('from'), 'select:function'], request: () => read(Query.from('people').select([select.func('strings/upper', [filter.ref('name')], 'uppercase_name')]).build()) },
  { name: 'select-expression', covers: [batchOpLabel('from'), 'select:expr'], request: () => read(Query.from('people').select([select.expr(select.selectExpr.add(select.selectExpr.field('age'), select.selectExpr.literal(1)), 'next_age')]).build()) },
  { name: 'select-distinct', covers: [batchOpLabel('from'), 'select:distinct'], request: () => read(Query.from('people').select(['name']).distinct().build()) },
  { name: 'select-labeled-mixed', covers: [batchOpLabel('from'), 'select:labels', 'select:field', 'select:aggregate'], request: () => read(Query.from('people').select([select.field('name', 'display_name'), select.count('age', { alias: 'number_of_ages' })]).build()) },
];

const readsCore: readonly NamedCase[] = [
  {
    name: 'plan-full', covers: [batchOpLabel('from'), 'reply:full'],
    request: () => read(Query.from('people').build()),
  },
  {
    name: 'plan-labels', covers: [batchOpLabel('from'), 'select:labels', 'reply:projection'],
    request: () => read(Query.from('people').select([select.field('age', 'years'), select.field('name', 'display_name')]).build()),
  },
  {
    name: 'plan-nested', covers: [batchOpLabel('from'), batchOpLabel('batch'), 'batch:nested', 'expr:$param'],
    request: () => {
      const inner = Batch.create('inner').add('read', Query.from('people').where(filter.gte('age', filter.param('minimum'))).select(['age', 'name']));
      const outer = Batch.create('outer').subBatch('nested', inner, { bind: { minimum: 18 } });
      return execute(outer.build().queries);
    },
  },
  {
    name: 'plan-for-each', covers: [batchOpLabel('from'), batchOpLabel('for_each'), batchOpLabel('from'), 'batch:for-each', 'expr:$query', 'expr:$param'],
    request: () => {
      const batch = Batch.create('foreach');
      batch.add('source', Query.from('people').select(['age']));
      batch.forEach('loop', batch.handle('source').column('age'), 'row', Batch.create('loop-body').add('read', Query.from('people').where(filter.eq('age', filter.param('row')))));
      return execute(batch.build().queries);
    },
  },
  {
    name: 'plan-repos', covers: [batchOpLabel('from'), batchOpLabel('from'), 'repo:main', 'repo:second'],
    request: () => execute({ main: Query.from('people').build(), second: Query.withRepo('second', 'people').build() }),
  },
  { name: 'read-group-having', covers: [batchOpLabel('from'), 'group:by', 'group:having', 'select:aggregate'], request: () => read(Query.from('people').select([select.field('name'), select.sum('age', { alias: 'total_age' })]).groupBy('name').having(filter.gt('total_age', 20)).build()) },
  { name: 'read-order-asc-null-first', covers: [batchOpLabel('from'), 'order:asc', 'order:nulls-first'], request: () => read(Query.from('people').orderByAsc('name', 'first').build()) },
  { name: 'read-order-desc-null-last', covers: [batchOpLabel('from'), 'order:desc', 'order:nulls-last'], request: () => read(Query.from('people').orderByDesc('age', 'last').build()) },
  { name: 'read-pagination-limit-offset', covers: [batchOpLabel('from'), 'pagination:limit-offset'], request: () => read(Query.from('people').limit(10).offset(20).build()) },
  { name: 'read-pagination-page', covers: [batchOpLabel('from'), 'pagination:page'], request: () => read(Query.from('people').page(2, 25).build()) },
  { name: 'read-pagination-after', covers: [batchOpLabel('from'), 'pagination:after'], request: () => read(Query.from('people').orderByAsc('age').after([30], 10, '8DfbjXLth7APvt3qQPgtf').build()) },
  { name: 'read-temporal-as-of-version', covers: [batchOpLabel('from'), 'temporal:as-of', 'temporal:version'], request: () => read(Query.from('people').asOfVersion(42n).build()) },
  { name: 'read-temporal-as-of-timestamp', covers: [batchOpLabel('from'), 'temporal:as-of', 'temporal:timestamp'], request: () => read(Query.from('people').asOfTimestamp(1_700_000_000_000).build()) },
  { name: 'read-temporal-history', covers: [batchOpLabel('from'), 'temporal:history'], request: () => read(Query.from('people').history({ from: { version: 10 }, to: { timestamp: 1_700_000_000_000 }, limit: 50, order: 'desc' }).build()) },
  { name: 'read-count-total-version', covers: [batchOpLabel('from'), 'count:total', 'read:with-version'], request: () => read(Query.from('people').where(filter.gte('age', 18)).countTotal().withVersion().build()) },
  { name: 'read-explain', covers: [batchOpLabel('from'), 'read:explain'], request: () => read(Query.from('people').where(filter.eq('age', 30)).explain().build()) },
  { name: 'unknown-read-empty-dictionary', covers: [batchOpLabel('from'), 'dictionary:empty', 'filter:eq'], dictionary: 'empty', request: () => read(Query.from('unknown_records').where(filter.eq('unknown_field', 7)).build()) },
];

export const reads: readonly NamedCase[] = [...readsCore, ...filters, ...expressions, ...selections];

const numericRow = (age: number, name: string) => ({
  rowKind: 'full', id: '8DfbjXLth7APvt3qQPgtf',
  value: { entries: [{ key: 1n, value: age }, { key: 2n, value: name }] },
});
const projectionRow = (age: number, name: string) => ({
  rowKind: 'projection', id: '8DfbjXLth7APvt3qQPgtf',
  values: { entries: [{ key: 0, value: age }, { key: 1, value: name }] },
});
const singleProjectionRow = (age: number) => ({
  rowKind: 'projection', id: '8DfbjXLth7APvt3qQPgtf',
  values: { entries: [{ key: 0, value: age }] },
});
const batchReply = (results: Record<string, object>): object => encodeDbResponse({
  kind: 'batch',
  response: { id: 1, results, execution_plan: [], execution_time_us: 0 },
} as never);
const nestedQueryResult = (records: readonly object[]) => ({ entries: [{ key: 1, value: records }] });
const childResults = (results: Record<string, object>) => ({
  entries: Object.entries(results).map(([slot, result]) => ({ key: Number(slot), value: result })),
});

/** Numeric replies for exactly the five cases with dedicated reply plans. */
export const planReplies: Record<string, () => object> = {
  'plan-full': () => batchReply({ '0': { records: [numericRow(37, 'Ada')] } }),
  'plan-labels': () => batchReply({ '0': { records: [projectionRow(37, 'Ada')] } }),
  'plan-nested': () => batchReply({
    '0': { records: [], value: childResults({ '0': nestedQueryResult([numericRow(37, 'Ada')]) }) },
  }),
  'plan-for-each': () => batchReply({
    '0': { records: [singleProjectionRow(37)] },
    '1': { records: [], value: [childResults({ '0': nestedQueryResult([numericRow(37, 'Ada')]) })] },
  }),
  'plan-repos': () => batchReply({
    '0': { records: [numericRow(37, 'Ada')] },
    '1': { records: [numericRow(41, 'Grace')] },
  }),
};
