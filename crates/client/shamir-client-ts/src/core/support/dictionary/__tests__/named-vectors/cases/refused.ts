/**
 * Requests every reader of the named form refuses, and the place it names. The
 * JSON is written by hand, because it is the JSON that is wrong. `ts: false`
 * marks what the TypeScript client lets through.
 */

export interface RefusedCase {
  readonly name: string;
  readonly named: unknown;
  readonly place: string;
  readonly ts?: false;
}

type Json = Readonly<Record<string, unknown>>;

const refusal = (name: string, named: Json, place: string): RefusedCase => ({ name: `refused ${name}`, named, place });

/** The TypeScript client sends it. */
const passed = (refused: RefusedCase): RefusedCase => ({ ...refused, ts: false });

const roots: readonly RefusedCase[] = [
  refusal('request without a name', {}, '$.op'),
  refusal('request named by a number', { op: 7 }, '$.op'),
  refusal('request nobody knows', { op: 'pong' }, '$.op'),
  refusal('member of a request without any', { op: 'ping', surprise: true }, '$.surprise'),
  refusal('unknown member', { op: 'tx_rollback', db: 'app', tx_handle: 41, surprise: true }, '$.surprise'),
  refusal('missing member', { op: 'tx_rollback', db: 'app' }, '$.tx_handle'),
  refusal('number for a text', { op: 'tx_rollback', db: 7, tx_handle: 41 }, '$.db'),
];

const handle = (name: string, tx_handle: unknown): RefusedCase =>
  refusal(name, { op: 'tx_rollback', db: 'app', tx_handle }, '$.tx_handle');

const integers: readonly RefusedCase[] = [
  handle('negative number for an unsigned one', -1),
  handle('fraction for an integer', 1.5),
  handle('text for an integer', '5'),
  handle('tag with a number', { $u64: 5 }),
  handle('tag beyond its type', { $u64: '18446744073709551616' }),
  handle('negative tag for an unsigned number', { $i64: '-1' }),
  handle('tag with a leading zero', { $i64: '05' }),
  handle('tag with a sign', { $i64: '+5' }),
  handle('float tag for an integer', { $f64: '5.5' }),
];

const request = (batch: Json): Json => ({ op: 'execute', query_version: 5, db: 'app', batch });

const batch = (name: string, members: Json, place: string): RefusedCase =>
  refusal(name, request(members), `$.batch${place}`);

const read: Json = { from: 'users' };

const batches: readonly RefusedCase[] = [
  batch('batch without an id', { queries: {} }, '.id'),
  batch('batch without operations', { id: 1 }, '.queries'),
  passed(batch('batch with a negative id', { id: -1, queries: {} }, '.id')),
  passed(batch('batch with a scope table', { id: 1, queries: {}, scopes: [] }, '.scopes')),
  batch('isolation nobody knows', { id: 1, queries: {}, isolation: 'none' }, '.isolation'),
  batch('result of an operation that is not there', { id: 1, queries: { a: read }, return_only: ['b'] }, '.return_only[0]'),
  passed(batch('alias that is a number', { id: 1, queries: { 0: read } }, '.queries.0')),
  batch('alias given twice', { id: 1, queries: { b: read, '@b': read } }, '.queries.@b'),
];

const entry = (name: string, operation: Json, place: string): RefusedCase =>
  batch(name, { id: 1, queries: { a: operation } }, `.queries.a${place}`);

const entries: readonly RefusedCase[] = [
  entry('entry without an operation', {}, ''),
  entry('operation nobody knows', { unknown_operator: true }, ''),
  entry('two operations in one entry', { from: 'users', insert_into: 'users', values: [] }, ''),
  passed(entry('entry in the form of the wire', { variant: 'from', from: 'users' }, '.variant')),
  entry('number for a table', { from: 7 }, '.from'),
  entry('repository without a table', { from: ['main'] }, '.from'),
  entry('unknown member of an operation', { from: 'users', limit: 5 }, '.limit'),
  entry('dependency that is not there', { from: 'users', after: ['b'] }, '.after[0]'),
  passed(entry('number for an alias', { from: 'users', after: [0] }, '.after[0]')),
  passed(entry('insert without records', { insert_into: 'users' }, '.values')),
  entry('list of nothing known', { list: 'planets' }, '.list'),
  entry('member of a list without any', { list: 'users', repo: 'main' }, '.repo'),
  entry('resource with a part missing', { chmod: { table: ['app', 'main'] }, mode: 1 }, '.chmod.table'),
  entry('resource of two kinds', { chmod: { database: 'app', function: 'f' }, mode: 1 }, '.chmod'),
  entry('variant without its members', { alter_subscription: 's', action: 'set_profile' }, '.action'),
  entry(
    'zero for a positive number',
    { alter_repo: 'main', durability: { wal_retention_max_bytes: 0 } },
    '.durability.wal_retention_max_bytes',
  ),
  entry('column label given twice', {
    from: 'users',
    select: { items: [{ type: 'field', path: ['name'] }, { type: 'field', path: ['address', 'name'] }], distinct: false },
  }, '.select.items[1]'),
  entry('grouping keys with the same implicit label', {
    from: 'users',
    select: { items: [{ type: 'count_all' }], distinct: false },
    group_by: { fields: [['home', 'city'], ['work', 'city']] },
  }, '.group_by.fields[1]'),
  entry('grouping key named like the count', {
    from: 'users',
    select: { items: [{ type: 'count_all', alias: 'city' }], distinct: false },
    group_by: { fields: [['address', 'city']] },
  }, '.group_by.fields[0]'),
  passed(entry('number for a column label', {
    from: 'users', select: { items: [{ type: 'count_all', alias: 0 }], distinct: false },
  }, '.select.items[0].alias')),
  passed(entry('slots of the grouping keys', {
    from: 'users', group_by: { fields: [['age']], output_slots: [1] },
  }, '.group_by.output_slots')),
];

const field = (name: string, value: unknown, place: string): RefusedCase =>
  entry(name, { from: 'users', where: { op: 'exists', field: value } }, `.where.field${place}`);

const fields: readonly RefusedCase[] = [
  field('empty field path', [], ''),
  field('number for a field', 7, ''),
  passed(field('field id', [1], '[0]')),
  field('field id in a path of names', ['address', 1], '[1]'),
  passed(field('output slot', { output: 0 }, '')),
  field('record id denied', { identity: false }, ''),
  entry('field of an index that is no path', { create_index: 'i', table: 'users', fields: ['age'] }, '.fields[0]'),
  entry('path for a field that is given back', {
    insert_into: 'users', values: [], select: { fields: [['address', 'city']] },
  }, '.select.fields[0]'),
];

const stored = (name: string, value: unknown, place = ''): RefusedCase =>
  entry(name, { insert_into: 'users', values: [{ body: value }] }, `.values[0].body${place}`);

const data: readonly RefusedCase[] = [
  stored('integer tag with a number', { $i64: 5 }),
  stored('integer tag beyond i64', { $i64: '9223372036854775808' }),
  stored('stored integer beyond 64 bits', { $big: '18446744073709551616' }),
  stored('decimal with an exponent', { $dec: '1e5' }),
  stored('stored NaN', { $f64: 'NaN' }),
  stored('stored infinity', { $f64: 'Infinity' }),
  stored('stored negative infinity', { $f64: '-Infinity' }),
  stored('float tag of no float', { $f64: 'inf' }),
  stored('bytes with padding', { $bin: 'AQ==' }),
  stored('bytes in another alphabet', { $bin: 'A+' }),
  stored('bytes with spare bits', { $bin: 'AR' }),
  stored('stored set', { $set: [1] }),
  stored('map tag without a map', { $map: 1 }),
  stored('tag nobody knows', { $weight: 1 }),
  stored('field of the record beside a function', { $ref: ['age'] }),
  stored('two expressions in one', { $fn: 'NOW', $expr: { op: 'add', args: [1, 2] } }),
  stored('data that is an expression to every reader', { $query: 'adults', path: '[0].name' }, '.$query'),
  entry(
    'expression for the value of a page key',
    { from: 'users', pagination: { mode: 'After', key: [{ $param: 'p' }] } },
    '.pagination.key[0]',
  ),
  entry('expression for an allowed value', {
    add_schema_rule: 'users', rule: { path: ['age'], type: 'any', one_of: [{ $fn: 'NOW' }] },
  }, '.rule.one_of[0]'),
  entry('field of the record in an operand', {
    update: 'users', set: { body: { $expr: { op: 'add', args: [{ $ref: ['age'] }, 1] } } },
  }, '.set.body.$expr.args[0].$ref'),
];

const compared = (name: string, value: unknown, place = ''): RefusedCase =>
  entry(name, { from: 'users', where: { op: 'eq', field: ['age'], value } }, `.where.value${place}`);

const comparisons: readonly RefusedCase[] = [
  entry('filter nobody knows', { from: 'users', where: { op: 'near', field: ['age'] } }, '.where.op'),
  compared('object for a literal', { city: 'Z' }),
  compared('map for a literal', { $map: { city: 'Z' } }),
  compared('set for a literal', { $set: [1] }),
  compared('member beside an expression', { $fn: 'NOW', surprise: 1 }, '.surprise'),
  compared('function without a name', { $fn: { args: [] } }, '.$fn.name'),
  compared('operator nobody knows', { $expr: { op: 'pow', args: [] } }, '.$expr.op'),
  compared('choice without its other half', { $cond: { if: { op: 'exists', field: ['age'] }, then: 1 } }, '.$cond.else'),
  compared('binding that is not there', { $param: 'p' }, '.$param'),
  compared('reference to nothing', { $query: 'b' }, '.$query'),
  compared('path that is broken off', { $query: 'a', path: '[0' }, '.path'),
  compared('member of an event nobody knows', { $event: 'time' }, '.$event'),
  entry('literal of a call beyond i64', {
    call: 'f', params: [{ $u64: '18446744073709551615' }],
  }, '.params[0]'),
];

const nested: readonly RefusedCase[] = [
  entry('binding that is a number', { batch: { id: 1, queries: {} }, bind: { 0: 1 } }, '.bind.0'),
  entry('loop without a binding', { over: [1], for_each: { id: 1, queries: {} } }, '.bind_row'),
  entry('binding of another body', {
    batch: { id: 1, queries: { b: { from: 'users', where: { op: 'eq', field: ['age'], value: { $param: 'p' } } } } },
    bind: {},
  }, '.batch.queries.b.where.value.$param'),
];

/** By hand and never built: see the head of the file. */
export const refused: readonly RefusedCase[] = [
  ...roots, ...integers, ...batches, ...entries, ...fields, ...data, ...comparisons, ...nested,
];
