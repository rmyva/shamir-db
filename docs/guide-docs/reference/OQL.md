# OQL reference

OQL (Object Query Language) is how ShamirDB is asked for data and told to change
it. This page lists what it can say. For a guided tour read
[Floor 1 of the guide](../guide/01-queries.md); for tables, indexes, schemas and
rights read the [DDL reference](DDL.md).

- [What OQL is](#what-oql-is)
- [Find the form you need](#find-the-form-you-need)
- [Reading](#reading)
- [Filters](#filters)
- [Values and expressions](#values-and-expressions)
- [Projections and aggregates](#projections-and-aggregates)
- [Writing](#writing)
- [Batches](#batches)
- [Transactions](#transactions)
- [Reading the past](#reading-the-past)
- [Search](#search)
- [Live queries](#live-queries)
- [Calling functions](#calling-functions)
- [What OQL does not have](#what-oql-does-not-have)
- [Limits](#limits)

## What OQL is

A query is an object, not a text. There is no query string to assemble, quote or
parse, and there will not be one: the object a builder makes is what travels to
the server (as MessagePack) and what the planner reads.

> The name is shared with other languages: the ODMG standard, Mendix, Apache
> Geode and Eclipse Memory Analyzer each have a textual `SELECT … FROM …`
> language called OQL. This is none of them.

The same request can be written in three ways:

| Form | Where | Example |
|---|---|---|
| TypeScript builder | `@shamir/client` in Node and browsers, and the Node package | `db.query('users').where(filter.gte('age', 18))` |
| Rust builder | `shamir_client::builder` | `Query::from("users").where_gte("age", 18)` |
| JSON document | `shamir-server shell`, `data …` commands | `{"table": "users", "where": {"gte": ["age", 18]}}` |

Examples below are TypeScript, with the JSON document where the shell has one.
The shell covers single operations and plain batches; expressions, dependencies
between operations, loops and subscriptions to a part of a table need a builder.
Rust forms are in the [Rust client guide](../guide/rust-client.md).

In the examples `client` is a connected client and `db` is `client.db('shop')`:

```ts
import { connect, filter, select, write, ddl, call, Query } from '@shamir/client';
```

> **Values from outside.** Expressions are made by the `filter.*` constructors only.
> An object from a request body that looks like one, such as `{"$ref": "token"}`, is
> refused with an error and never evaluated. Do check the type of outside values
> anyway, and never pass a whole filter that came from outside.

## Find the form you need

| I want to | Use | Section |
|---|---|---|
| read rows that match | `db.query(t).where(f)` | [Reading](#reading) |
| the first N in order | `.orderByDesc(field).limit(n)` | [Reading](#reading) |
| the next page (needs a sorted index) | `.after(key, limit, id)` | [Pages](#pages) |
| walk a large result | `db.cursor(query, pageSize)` | [Pages](#pages) |
| count, sum, average | `select.*`, `.groupBy()` | [Projections and aggregates](#projections-and-aggregates) |
| add, or change if it exists | `write.insert`, `write.upsert` | [Writing](#writing) |
| get the row or create it | `write.insert(…).onConflictSelect([…])` | [Writing](#writing) |
| change only what I have seen | `.expectedVersion(v)` | [Writing](#writing) |
| use one result in the next operation | `filter.queryRef('@alias', path)` | [Batches](#batches) |
| run an operation only if … | `{ when: … }` | [Batches](#batches) |
| all or nothing | `.transactional()`, `db.tx(…)` | [Transactions](#transactions) |
| the row as it was | `.asOfVersion(v)`, `.history()` | [Reading the past](#reading-the-past) |
| find text or similar vectors | `filter.fts`, `filter.vectorSimilarity` | [Search](#search) |
| be told about changes | `db.runLive(batch)` | [Live queries](#live-queries) |
| see which index is used | `.explain()` | [Reading](#reading) |

## Reading

```ts
const rows = await db.query('orders')
  .where(filter.eq('state', 'open'))
  .andWhere(filter.gt('total', 100))
  .orderByDesc('total')
  .limit(20)
  .rows();
```

```json
{
  "table": "orders",
  "where": {
    "and": [
      {"eq": ["state", "open"]},
      {"gt": ["total", 100]}
    ]
  },
  "order": [
    {"field": "total", "desc": true}
  ],
  "limit": 20
}
```

| Part | TypeScript | Shell key | Notes |
|---|---|---|---|
| table | `db.query('t')` | `table` | in repository `main` |
| other repository | `db.withRepo('cold', 't')` | `repo` | |
| condition | `.where(f)`, `.andWhere(f)`, `.orWhere(f)` | `where` | see [Filters](#filters) |
| columns | `.select([…])` | `select` | all fields when left out |
| no duplicates | `.distinct()` | `distinct` | |
| groups | `.groupBy('a', 'b')` | `group_by` | |
| condition on groups | `.having(f)` | `having` | the only place where a filter may name a selected result |
| order | `.orderByAsc(f, nulls?)`, `.orderByDesc(f, nulls?)` | `order` | several calls add keys |
| page | `.limit(n)`, `.offset(n)`, `.page(p, size)` | `limit`, `offset` | |
| total count | `.countTotal()` | `count_total` | in `pagination.total_count`; counts every match |
| record versions | `.withVersion()` | `with_version` | for `expectedVersion` |
| plan only | `.explain()` | `explain` | no rows are read |

End with `.rows()` for the rows, or `.ex()` for the whole result (rows, statistics,
pagination, versions, plan).

A field is named by a string (`'total'`) or, inside a nested object, by a list of
steps (`['address', 'city']`). The shell also takes `"address.city"`. In
TypeScript a string is always one step: `'address.city'` is a field with a dot in
its name.

**Order.** Without an order the sequence of rows is not a promise. Rows with equal
keys follow the record id, in the direction of the last key, with an index or
without one, so neighbouring pages neither lose nor repeat a row.

**A read that cannot be answered as asked is refused**, never answered in part:
for example `history` with `orderBy`, or a vector search inside `or`. The list is in
[Floor 1, §4](../guide/01-queries.md#4-ranges-sorting-limits).

### Pages

`offset` reads and drops the skipped rows. For deep pages continue from the last
row instead. This example assumes a ready sorted index on `orders.total`:

```ts
const first = await db.query('orders').orderByAsc('total').limit(50).rows();
const last = first[first.length - 1];
const next = await db.query('orders')
  .orderByAsc('total')
  .after([last.total], 50, String(last._id))
  .rows();
```

The record id makes rows with an equal key safe. A key is a scalar, one per order
item. Groups, aggregates and `distinct` have no such continuation.

Outside a transaction, and in a Pessimistic one, `.after` needs a ready sorted index
on the one `ORDER BY` field, a positive limit, and no `WHERE` or `countTotal()`.
Otherwise the read is refused.

```ts
const ordersTotalIndex = ddl.createIndex(
  'orders_total_sorted',
  'orders',
  [['total']],
  { sorted: true },
);
```

What `.after` needs and allows in each kind of read:

| Kind of read | Index needed | `WHERE` allowed | Total allowed |
|---|---|---|---|
| Latest state | Yes | No | No |
| Snapshot or Serializable transaction | No | Yes | Yes |
| `asOf` | No | No | Yes |

Use cursors for filtered reads or a stable view. Unordered pages resume after the
last row; eligible one-field sorted-index pages seek by key until the index
changes, while other pages rescan the pinned snapshot.

A cursor keeps one consistent view of the table on the server and hands it out
page by page:

```ts
for await (const row of db.cursor(db.query('orders').orderByAsc('total'), 500)) {
  console.log(row);
}
```

The cursor gives all rows, so its query has no `limit`, `offset`, `page` or `after`:
such a query is refused. Leave the loop to stop earlier.

## Filters

A filter is a tree of these operators. "Live" says whether a subscription accepts it.

| Meaning | TypeScript | Shell | Live |
|---|---|---|---|
| equal, not equal | `filter.eq(f, v)`, `filter.ne(f, v)` | `eq`, `ne` | yes |
| greater, less | `filter.gt`, `gte`, `lt`, `lte` | `gt`, `gte`, `lt`, `lte` | yes |
| in a list | `filter.in_(f, [...])`, `filter.notIn(f, [...])` | `in`, `not_in` | yes |
| between, both ends included | `filter.between(f, a, b)` | `between` | no |
| missing or null | `filter.isNull(f)`, `filter.isNotNull(f)` | `is_null`, `is_not_null` | yes |
| the field is there, null included | `filter.exists(f)`, `filter.notExists(f)` | `exists`, `not_exists` | yes |
| text pattern, `%` and `_` | `filter.like(f, p)`, `filter.ilike(f, p)` | `like`, `ilike` | no |
| regular expression | `filter.regex(f, p)` | `regex` | no |
| a list holds a value | `filter.contains(f, v)` | `contains` | no |
| … any, all of them | `filter.containsAny(f, [...])`, `filter.containsAll(f, [...])` | `contains_any`, `contains_all` | no |
| all, any, not | `filter.and([...])`, `filter.or([...])`, `filter.not(f)` | `and`, `or`, `not` | yes |
| words in a text | `filter.fts(f, q, 'and')` | `fts` | no |
| nearest vectors | `filter.vectorSimilarity(f, vec, k)` | `vector` | no |
| a function of a field | `filter.computed('lower', f, 'eq', v)` | — | no |
| two values, no field | `filter.valueEq(a, b)`, `valueNe`, `valueGt`, `valueGte`, `valueLt`, `valueLte` | — | — |

```ts
const found = await db.query('users').where(
  filter.and([
    filter.between('age', 30, 50),
    filter.or([
      filter.eq(['address', 'city'], 'Riga'),
      filter.ilike('email', '%@example.com'),
    ]),
  ]),
).rows();
```

- Numbers compare by value: an integer and a float that are equal are equal.
- `_id` cannot be filtered. Read one record by id with `client.getRecord`, or in the
  shell with `data get`.
- `filter.computed` takes `lower`, `upper`, `trim`, `length` or the name of a
  registered scalar function. A functional index answers it; without the index the
  table is scanned.
- Which filter uses which index is in the
  [DDL reference](DDL.md#which-index-answers-what).

## Values and expressions

Where a value is expected, a constant or an expression can stand. The server
evaluates expressions.

| Expression | TypeScript | Meaning |
|---|---|---|
| field | `filter.ref('price')` | a field of the same record |
| result | `filter.queryRef('@user', '[0].id')` | a value from an earlier operation of the batch |
| function | `filter.fn('strings/lower', [x])` | a built-in or registered scalar function |
| arithmetic, text, logic | `filter.expr('add', [a, b])` | `add sub mul div mod neg`, `concat lower upper trim length`, `and or not`, `eq ne gt gte lt lte` |
| choice | `filter.cond(ifFilter, a, b)`, `filter.switchCase([[f, v], …], other)` | the first condition that holds |
| parameter | `filter.param('order_id')` | the element of a loop, or a `bind` of a sub-batch |
| event | `filter.event('key')` | the change that woke a subscription |

```ts
// Orders whose paid amount does not match price × quantity.
const wrong = await db.query('orders').where(
  filter.ne('paid', filter.expr('mul', [filter.ref('price'), filter.ref('qty')])),
).rows();
```

Not every expression fits everywhere. A combination that has no answer is refused
before anything runs.

| | row filter | written value | `when`, loop list, `bind`, call parameter |
|---|---|---|---|
| `ref` | yes | only as an argument of `fn`, and reads the record being written | no |
| `queryRef`, `fn`, `expr` | yes | yes | yes |
| `cond` on a field | yes | no | no |
| `cond` on values (`valueGte`, …) | yes | yes | yes |

An expression costs far more per row than a comparison with a constant (measured:
about 29 times for one `cond`, 190 times for arithmetic on two fields). On a large
table let an index narrow the rows first.

## Projections and aggregates

```ts
const report = await db.query('orders')
  .where(filter.eq('state', 'paid'))
  .select([
    select.field('customer'),
    select.countAll('orders'),
    select.sum('total', { alias: 'spent' }),
  ])
  .groupBy('customer')
  .having(filter.gt('spent', 1000))
  .orderByDesc('spent')
  .rows();
```

```json
{
  "table": "orders",
  "where": {"eq": ["state", "paid"]},
  "select": [
    "customer",
    {"count": "*", "as": "orders"},
    {"sum": "total", "as": "spent"}
  ],
  "group_by": ["customer"],
  "having": {"gt": ["spent", 1000]},
  "order": [
    {"field": "spent", "desc": true}
  ]
}
```

| Item | TypeScript | Shell |
|---|---|---|
| a field, renamed | `select.field('name', 'who')` | `"name"` |
| number of rows | `select.countAll(alias?)` | `{"count": "*"}` |
| aggregate | `select.count`, `sum`, `avg`, `min`, `max` with `{ alias, distinct }` | `{"sum": "price", "as": "total"}` |
| library aggregate | `select.aggregateFn('percentile', 'ms', { args: [0.9] })` | — |
| function per row | `select.func('strings/upper', [filter.ref('name')], 'NAME')` | — |
| arithmetic per row | `select.expr(…)` with `selectExpr.*` | — |

A sorted index answers `min` and `max` from its ends. Grouping, `distinct` and an
order without a suitable index hold the matching rows in server memory.

## Writing

| Operation | TypeScript | Shell command |
|---|---|---|
| add | `write.insert('t', row)`, or a list of rows | `data insert` |
| add, or return the existing row | `write.insert('t', rows).onConflictSelect(['email'])` | — |
| change | `write.update('t').where(f).set({...})` | `data update` |
| change the record with this key, or add it | `write.upsert('t', key, value)` | `data upsert` |
| remove | `write.del('t', f)` | `data delete` |

```ts
await db.run(write.insert('users', [
  { email: 'ann@example.com', name: 'Ann', address: { city: 'Riga' } },
  { email: 'bob@example.com', name: 'Bob' },
]));

await db.run(write.update('users')
  .where(filter.eq('email', 'ann@example.com'))
  .set({ name: 'Anna' }));

await db.run(write.upsert('users', { email: 'bob@example.com' }, {
  email: 'bob@example.com',
  name: 'Robert',
}));

await db.run(write.del('users', filter.eq('email', 'bob@example.com')));
```

- **`update` without `where` changes every record.** A `del` always needs its filter.
- Without a unique index on the key, two upserts of one new key at the same time
  may add two records.
- `update` and `upsert` set the fields they are given and keep the others. A nested
  object or a list is one value: the new one replaces the old one whole.
- Every record gets an id, `_id`, that the server makes.
- `onConflictSelect` takes exactly the fields of a unique index. Two clients that
  insert the same new key at once both get the one row.
- The rows a write returns are chosen with `returning` / `returningFields`.
- `NaN` and the infinities are refused.

**Change only what you have seen.** Read with `.withVersion()`, then pass the
version back. If any matched record has another version by now, the whole write is
refused with `version_conflict`:

```ts
const seen = await db.query('users')
  .where(filter.eq('email', 'ann@example.com'))
  .withVersion()
  .ex();
await db.run(write.update('users')
  .where(filter.eq('email', 'ann@example.com'))
  .set({ name: 'Anna Maria' })
  .expectedVersion(seen.versions![0]));
```

## Batches

A batch sends several operations in one round trip. Each has an alias, and its
result comes back under that alias.

```ts
const resp = await db.batch()
  .add('user', db.query('users').where(filter.eq('email', 'ann@example.com')))
  .add('orders', db.query('orders').where(
    filter.eq('user_id', filter.queryRef('@user', '[0]._id')),
  ))
  .run();
console.log(resp.results.orders.records);
```

A path starts at the result: `[0].name` is a field of the first row, `[].name` is
that field of all rows, `.count` is the number of rows.

| Option of `.add(alias, op, …)` | Meaning |
|---|---|
| `after: ['schema']` | run later than these. Not needed next to a `queryRef`, which already orders the two |
| `when: filter` | run only if this holds; otherwise the result says `skipped: true` |
| `returnResult: false` | run, but leave the result out of the reply |
| `abortOnSkip: true` | in a transactional batch: a skipped operation aborts it |

If an operation is skipped, those that read its result are skipped too. Those that
only come `after` it still run.

```ts
const paid = await db.batch()
  .add('account', db.query('accounts').where(filter.eq('owner', 'ann')))
  .add('debit', write.insert('ledger', { owner: 'ann', amount: -40 }), {
    when: filter.valueGte(filter.queryRef('@account', '[0].balance'), 40),
  })
  .transactional()
  .run();
console.log(paid.results.debit.skipped);
```

`when` has no row to look at, so it compares values (`filter.valueGte`), not fields.

**One of several.** `.switchCase([{ alias, condition, op }, …], { alias, op })` runs
exactly one branch.

**A loop.** The list is computed once, then the body runs for each element:

```ts
const loop = db.batch();
loop.add('open', db.query('orders').where(filter.eq('state', 'open')));
const body = db.batch();
body.add('note', write.insert('audit', { order: filter.param('id'), note: 'checked' }));
loop.forEach('each', loop.handle('open').column('number'), 'id', body);
await loop.transactional().run();
```

**A batch inside a batch.** `.subBatch(alias, inner, { bind: { name: value } })` gives
the inner batch its own aliases and passes values in as parameters.

**For the whole batch:**

| Method | Values |
|---|---|
| `.transactional(isolation?)` | see [Transactions](#transactions) |
| `.durability(level)` | `'buffered'` (survives a crash of the process), `'synced'` (survives power loss) |
| `.indexVisibility(mode)` | `'sync'`, `'async'` |
| `.limits({...})` | lower the [limits](#limits) for this batch |

In the shell a batch is `data apply` with
`{"ops": [{"insert": {…}}, {"query": {…}}], "transaction": true}`.

## Transactions

Without `.transactional()` every operation commits by itself. With it the batch is
one transaction: everything is stored, or nothing.

```ts
const moved = await db.batch()
  .add('out', write.insert('ledger', { owner: 'ann', amount: -40 }))
  .add('in', write.insert('ledger', { owner: 'bob', amount: 40 }))
  .transactional('serializable')
  .run();
console.log(moved.transaction?.status); // 'committed' or 'aborted'
```

When the next step depends on code of yours, keep a transaction open:

```ts
const done = await db.tx(async (tx) => {
  const [account] = await tx.rows(tx.query('accounts').where(filter.eq('owner', 'ann')));
  if (Number(account.balance) < 40) throw new Error('not enough');
  await tx.run(write.insert('ledger', { owner: 'ann', amount: -40 }));
  return account.owner;
}, { isolation: 'serializable' });
console.log(done);
```

An exception rolls back. A refused batch that had already prepared a change leaves
only the rollback (`tx_rollback_only`).

| Isolation | Promise |
|---|---|
| `'snapshot'` (default) | all queries see one moment. `update`, `delete` and `upsert` pick rows by their newest values; if another transaction changes one of them before the commit, the last writer wins with its whole row |
| `'serializable'` | also: a commit fails with `tx_conflict` if another transaction changed what this one read. Rows newly inserted into a scanned range are not noticed |
| `'pessimistic'` | the rows it touches are locked for other pessimistic transactions; a commit fails with `tx_conflict` if another writer changed one it writes |

- A single operation outside a transaction never undoes the change of another one:
  the server repeats it when its row has changed meanwhile.
- One transaction works in one repository.
- DDL and function calls do not take part in a transaction.
- On `tx_conflict` start again from the beginning.
- If the connection is lost during a commit the outcome is unknown: check before you
  repeat.

## Reading the past

The server keeps old versions only if the table has a
[retention](DDL.md#retention) that says so; by default it keeps the current one. A point
older than the kept history is refused with `as_of_below_history_floor`.

`asOfTimestamp` resolves to the greatest version whose recorded commit
timestamp is not later than the requested time. If the server clock was set
back (NTP correction, manual change), commits written before the rollback
carry later timestamps, so a requested time inside the rolled-back window
also makes those intervening commits visible — the answer can be newer than
expected. Versions are the exact, rollback-proof form — prefer `asOfVersion`
when in doubt. `history()` lists the versions of the
rows that exist now; a deleted row's past versions appear only in an
`AsOf` read.

```ts
const before = await db.query('prices').where(filter.eq('sku', 'A1')).asOfVersion(120).rows();
const changes = await db.query('prices').where(filter.eq('sku', 'A1')).history({ limit: 10 }).rows();
console.log(before, changes);
```

| Form | Shell key |
|---|---|
| `.asOfVersion(v)` | `as_of_version` |
| `.asOfTimestamp(ms)` | `as_of_timestamp` |
| `.history({ from, to, limit, order })` | `history: true` |

`ddl.changesSince(version)` reads the journal of a repository from a version on
(shell: `changes REPO FROM`). Without `limit` at most 1000 events come back and
nothing says whether more follow: ask again from the version of the last event
until the list is empty.

## Search

```ts
const texts = await db.query('posts')
  .where(filter.fts('body', 'transaction log', 'and'))
  .rows(); // best match first

const near = await db.query('docs').where(
  filter.and([
    filter.vectorSimilarity('embedding', [0.1, 0.9, 0.3], 10),
    filter.eq('lang', 'en'),
  ]),
).rows();
console.log(texts, near);
```

- `fts` finds records with all words (`'and'`) or any word (`'or'`). An `fts` index
  ranks them (BM25), also next to other conditions joined by `and`. Under `or` and
  `not`, in a transaction, in an update or delete and beside `vectorSimilarity` the
  same rows match, but they are not ranked. Without the index, inside `$cond` and
  in a live subscription words are compared literally, without word endings.
- `vectorSimilarity` needs a ready vector index. It is allowed only in a read, as the
  whole filter or as one member of its top `and`; anywhere else it is refused.
- The order is the only trace of the ranking: the score itself is not in the answer.
- More in [Floor 6](../guide/06-search.md).

## Live queries

```ts
const { subs } = await db.runLive(
  db.batch().subscribe('open', { table: 'orders', where: filter.eq('state', 'open') }, { initial: true }),
);
for await (const event of subs.open) {
  console.log(event);
}
```

The server sends each committed change that matches. `initial: true` sends the
matching records first. Instead of the record a subscription can deliver only keys
(`deliver: 'keys'`), run a batch (`handle`) or call a function (`call`) for each
change. Filters are limited to those marked "Live" [above](#filters).

Delivery is best effort: a gap is announced, not repaired, and a reader that is too
slow is disconnected. After a lost connection read the current state and subscribe
again, or go on from a version with `fromVersion`. The shell form is `data watch`.

Leaving the loop (`break`) only stops reading in this client; the server keeps the
subscription until the connection closes. End it with `await subs.open.unsubscribe()`.
Details: [subscriptions](../client-server-protocol-spec/SUBSCRIPTIONS.md).

## Calling functions

```ts
const sum = await db.batch().add('sum', call('add', [3, 5])).run();
console.log(sum.results.sum.value);
```

`call` runs a stored procedure. Built-in scalar functions (`math/`, `strings/`,
`datetime/`, `crypto/` and others) are used inside queries with `filter.fn` and
`select.func`. How to write your own: [Floor 5](../guide/05-functions.md).

## What OQL does not have

These are left out on purpose, not missing by accident:

| Not there | Instead |
|---|---|
| a text form, SQL | the builders and the shell's JSON documents |
| `JOIN`, correlated subqueries | a batch: read one table, use the result in the next with `queryRef` |
| `UNION`, `INTERSECT` | several operations of a batch, combined by the application |
| window functions, `ROLLUP`, recursive queries | a stored function |
| cross-repository transactions, savepoints | tables that change together belong in one repository |

## Limits

| Limit | Default | Highest |
|---|---|---|
| operations in a batch | 50 | 1,000 |
| chain of dependent operations | 10 | 1,000 |
| batches inside batches | 4 | 64 (10 on the wire) |
| repetitions of a loop | 1,000 | 10,000 |
| run time | 30 s | 3,600 s |
| size of a result | 10 MiB | 100 MiB |
| rows in a page | 100,000 | 100,000 |
| `offset` | 1,000,000 | 1,000,000 |
| depth of a filter | 64 | 64 |

A server can be configured with lower values. The full list is in the
[limits reference](../LIMITS_REFERENCE.md).
