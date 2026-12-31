בְּשֵׁם יהוה הָרַחֲמָן וְהַחַנּוּן

# Floor 1 — Queries: filters, batches, indexes

[Русский](ru/01-queries.md)

The KV store from floor 0 already works. But the data grows: you need selection
by fields, ranges, sorting, indexes. That is what this floor is about.

The examples below use the TS client `@shamir/client`. Connect as on floor 0:
`const db = client.db('default')`.

## 1. Filters: `where`

Each `db.query(table)` takes an optional `.where(filter.*)` — a filter built with
the builder. Here are the main operations.

### Comparisons

```ts
import { filter } from '@shamir/client';

// equals
const rows = await db.query('users').where(filter.eq('status', 'active')).rows();
```

| Method | Meaning | Example |
|---|---|---|
| `filter.eq(f, v)` | equals | `filter.eq('status', 'active')` |
| `filter.ne(f, v)` | not equals | `filter.ne('status', 'inactive')` |
| `filter.gt(f, v)` | greater than | `filter.gt('age', 18)` |
| `filter.gte(f, v)` | greater than or equal | `filter.gte('salary', 50000)` |
| `filter.lt(f, v)` | less than | `filter.lt('age', 65)` |
| `filter.lte(f, v)` | less than or equal | `filter.lte('score', 100)` |

The value is a string, a number, a boolean or `null` — Shamir converts the type
itself.

### Checking for null / field existence

```ts
// the field is absent or equals null
db.query('users').where(filter.isNull('deleted_at'))

// the field is present and not null
db.query('users').where(filter.isNotNull('email'))
```

`filter.isNull` — the field is absent or equals `null`. `filter.isNotNull` — the
field is present and not null.

### `in_` / `notIn` — a list of values

```ts
// the field is in the list
db.query('users').where(filter.in_('status', ['active', 'pending']))

// the field is not in the list
db.query('users').where(filter.notIn('status', ['banned']))
```

### `between` — a range inclusive at both ends

```ts
db.query('users').where(filter.between('age', 25, 35))
```

Equivalent to `age >= 25 AND age <= 35`. Both bounds are inclusive.

### `like` / `ilike` — a string pattern

```ts
// LIKE
db.query('users').where(filter.like('email', '%@example.com'))

// Case-insensitive LIKE
db.query('users').where(filter.ilike('email', '%@EXAMPLE.COM'))
```

`%` is any sequence, `_` is one character; both match line breaks too, as in
SQL. `ilike` is the case-insensitive variant. In `regex`, `.` does not match a
line break unless the pattern starts with `(?s)`.

### `exists` / `notExists` — whether a record has the field

```ts
db.query('users').where(filter.exists('email'))
db.query('users').where(filter.notExists('temp'))
```

### Combining: `and`, `or`, `not`

```ts
// AND through andWhere
db.query('users')
  .where(filter.gte('age', 30))
  .andWhere(filter.lte('age', 50))

// AND + OR — nested combinators
db.query('users').where(
  filter.and([
    filter.gte('age', 30),
    filter.lte('age', 50),
    filter.or([
      filter.eq('city', 'NYC'),
      filter.eq('city', 'LA'),
    ]),
  ])
)

// NOT
db.query('users').where(filter.not(filter.eq('status', 'deleted')))
```

Any nesting depth is allowed. `filter.and([...])` / `filter.or([...])` take an
array, `filter.not(f)` takes one filter.

### Field path: a string or an array

`field` accepts **two formats**:

* **String** — a top-level field: `filter.eq('id', ...)` (the common case).
* **Array** — a nested path: `filter.eq(['address', 'city'], 'NY')` →
  `record.address.city`.

For a one-element path a string and an array are equivalent: `'id'` === `['id']`.

```ts
db.query('users').where(filter.eq(['address', 'city'], 'NY'))
```

### Conditional values: `$cond`/`switch_case`

`filter.cond(ifFilter, then, orElse)` is a ternary operator over `FilterValue`:
if `ifFilter` is true for the row, the value becomes `then`, otherwise `orElse`.
The branches can themselves be `$cond` (nesting), which gives a switch-case over
any number of conditions:

```ts
import { filter } from '@shamir/client';

// tier by score: >=100 → vip, >=50 → regular, otherwise newbie
db.query('users').where(
  filter.valueEq(
    filter.switchCase(
      [
        [filter.gte('score', 100), 'vip'],
        [filter.gte('score', 50), 'regular'],
      ],
      'newbie',
    ),
    'vip',
  ),
)

// the equivalent hand-written cond()
filter.cond(
  filter.gte('score', 100),
  'vip',
  filter.cond(filter.gte('score', 50), 'regular', 'newbie'),
)
```

`filter.switchCase(cases, defaultValue)` is sugar over `cond()`: a list of
`[condition, value]` pairs (the first true condition wins) plus `defaultValue`,
folded into a chain of nested `$cond` from right to left — so 4+ branches need no
hand-nested parentheses.

`filter.expr(op, args)` is arithmetic/strings/logic/comparison as a value
(`$expr`), not as a filter condition:

```ts
// age + score as a value (used, for example, inside a $cond branch
// or as an argument of filter.gte/eq)
filter.expr('add', [filter.ref('age'), filter.ref('score')])
```

**Where it works.** A `$cond` condition on a row field works where there is a row
(`where`, `select`, aggregates); in record values only value comparisons work, see
below. `$cond`/`$expr`/`$fn`/`$query`/`$param` are evaluated in `where` filters,
in `$fn` arguments (`filter.fn(name, args)`), in `when`, in `for_each`'s `over`
— **and as a value inside `INSERT`/`UPDATE`/`SET`(upsert)**:
`write.insert(...)`/`.update().set(...)`/`write.upsert(...)` accept any
`WriteValue` (Rust: `Doc::set(key, impl Into<FilterValue>)`), and on insert or
update the engine resolves any embedded `$query`/`$fn`/`$cond`/`$expr` marker to
its REAL value — instead of writing the marker object literally as the field
value.

```ts
import { filter, write } from '@shamir/client';

const resp = await db.batch()
  .add('user', db.query('users').where(filter.eq('name', 'alice')))
  .add('order', write.insert('orders', {
    // owner resolves to the REAL name of the first `user` record at insert —
    // not to the literal object { "$query": "@user", "path": "[0].name" }.
    owner: filter.queryRef('@user', '[0].name'),
    // band resolves to "vip"/"regular" by the value of total (no record
    // field is required — $cond/$expr inside a write value work only with
    // values/queryRef/param, NOT with $ref to a field of the same
    // document that does not exist yet — see the limitation below).
    band: filter.cond(filter.valueGte(100, 50), 'vip', 'regular'),
    total: 100,
  }))
  .run();
```

**What a record value cannot read.** On insert, `update`, `upsert`, in a
sub-batch's `bind`, in the `for_each` list and in call parameters there is no
table row. Anything that depends on a row and used to silently give the wrong
value is rejected before the batch runs (code `validation`):

1. a `$cond` condition on a field (`filter.eq`, `filter.gte`, `filter.isNull`,
   etc.) — at any depth. Only value comparisons are allowed (`filter.valueEq`,
   `filter.valueGte`, …) over literals, `$query` and `$param`, as well as their
   `and`/`or`/`not`;
2. `$ref` inside such a comparison;
3. `$ref` in a call parameter (the function used to receive `null`).

`$ref` in `insert`/`update`/`upsert` is allowed only as an argument of `$fn`, and
it reads a field of the SAME document being written:
`{ name: 'EVE', low: filter.fn('strings/lower', [filter.ref('name')]) }`. It is
not a field of the already stored row: in `update.set` only the fields of the
`set` itself are visible. If the field is not there, or `$ref` stands on its own,
inside `$expr` or in a `$cond` branch, the operation fails with an error.

A marker that does not resolve (for example a `$query` ref to a non-existent
alias, or the batch itself referring to such an alias — which the planner also
catches BEFORE execution) is an explicit error (`BatchError`, code
`malformed_marker`/`unbound_param` depending on the cause), not garbage silently
written to the table.

**Dependencies inside branches.** A `$cond` branch (`then`/`else`) can refer to
the result of another query of the same batch through `filter.queryRef`: the
planner finds such references inside `$cond`/`$expr`/`$fn` in conditions, in
`when` and in record values, and runs the needed query first.

**About performance.** `$cond` and `$expr` are evaluated on every row, so they
cost more than a flat comparison. A `$cond` condition is compiled once per query,
not for each row. They do not replace a secondary index: for frequent filters
store the ready value in a field and index it.

## 2. Multi-query batches

Several operations — one round trip. Aliases are the keys in `.add(alias, ...)`;
the results come back in `resp.results[alias]`. An alias is unique in a batch
(`a` and `@a` are the same one): a repeat is rejected with `BatchAliasError`.

### Independent operations

```ts
import { Query, write } from '@shamir/client';

const resp = await db.batch()
  .add('users',  db.query('users'))
  .add('orders', db.query('orders'))
  .add('seed',   write.insert('users', [{ name: 'Alice', score: 100 }]))
  .run();

resp.results.users.records;
resp.results.orders.records;
```

Reads and writes can be mixed. The engine orders execution correctly.

### Hiding intermediate results

`.add(alias, op, { returnResult: false })` — the operation runs, but its result
is not returned. Convenient for intermediate writes:

```ts
const resp = await db.batch()
  .add('setup', write.insert('users', [{ name: 'Alice' }]), { returnResult: false })
  .add('read',  db.query('users'))
  .run();

resp.results.read.records; // ['Alice']
// resp.results.setup — absent
```

### Dependent queries: `filter.queryRef`

One query can refer to the result of another through
`filter.queryRef('@alias', path)`.

```ts
const resp = await db.batch()
  .add('user', db.query('users').where(filter.eq('name', 'alice')))
  .add('user_orders', db.query('orders').where(
    filter.eq('user_id', filter.queryRef('@user', '[0].id'))
  ))
  .run();

resp.results.user_orders.records; // alice's orders
resp.execution_plan;               // [['user'], ['user_orders']] — two stages
```

`'[0].id'` — take the field `id` from the first record of the result `user`. The
planner builds the stages automatically: `user` → `user_orders`.

The short `path` notation supports navigation in a result: `[0].field`,
`[].field` (all elements), `.count` / `.length`.

### `$query`/`queryRef` vs `after` — which to choose

In one sentence: **`queryRef` creates a dependency edge by itself** (the engine
sees that `user_orders` reads the data of `user` and automatically puts it in the
next stage) — **`after` is needed only where there is no data flow** but the order
still matters. The classic case is DDL before DML: `create_table` returns nothing
that `insert` could read through `queryRef`, so the only way to say "create the
table first" is an explicit `after`.

```ts
import { ddl, write, filter } from '@shamir/client';

const resp = await db.batch()
  .add('schema', ddl.createTable('users', { if_not_exists: true }))
  .add('seed', write.insert('users', [{ name: 'Alice', score: 100 }]), {
    after: ['schema'], // order only — insert does not read the result of create_table
  })
  .add('scored', db.query('users').where(
    filter.gt('score', filter.queryRef('@seed', '[0].score'))
  ))
  .run();
```

Three stages: `schema` → `seed` → `scored`. The edge `seed` → `schema` came from
`after` (explicit, `EdgeKind::Explicit`); the edge `scored` → `seed` came from
`queryRef` (`EdgeKind::DataFlow`) — the engine found it itself, without any
`after`.

**Important:** an `after` dependency is ONLY the order of execution, not access to
data. `after: ['seed']` without `queryRef` guarantees that `seed` runs earlier,
but gives `scored` nothing to read from the result of `seed` — for that you need
`filter.queryRef`. If you need both (order AND data), a single `queryRef` is
enough: it both orders and passes data. `after` is redundant then.

For debugging, `resp.execution_plan` (the stages) now comes with
`resp.edge_provenance` — a map `alias -> dep_alias -> "explicit" | "data_flow" |
"both"` showing which mechanism produced each dependency edge. The field is
omitted on the wire if there are no dependencies.

Batches are **not** executed in parallel by OS threads within a stage — the stages
of `execution_plan` remain a logical grouping of independent queries, and
execution is sequential (see
`docs/dev-artifacts/design/oql-01-stage-parallelism-adr.md`).

### Conditional execution: `when`/`switch`

Each `.add(alias, op, { when: <Filter> })` — the operation runs only if `when`
evaluates to `true`. Without `when` (or with `when` absent) the behaviour is as
before: the op always runs. This is NOT the same as `$cond`/`switch_case` from §1
"Conditional values" — there the condition chooses one of two VALUES inside a
query that is already running; `when` decides whether the operation ITSELF runs at
all (INSERT/UPDATE/DELETE/DDL/Call/sub-batch) — see the ADR
`docs/dev-artifacts/design/oql-03-conditional-execution-adr.md`, Decision 1.

`when` conditions based on COMPARING record FIELDS (`filter.eq`/`filter.gt`/
`filter.gte`/`filter.lt`/`filter.lte`/`filter.ne`/`filter.fieldEq`) make no sense
inside `when`: `when` is not executed against a real row — there is simply no
record whose field could be referred to. Using one of these variants inside `when`
is now **explicitly rejected at the planning stage**
(`BatchError::InvalidWhenFilter`), rather than silently collapsing into a fixed
result.

**To compare values inside `when`, use `filter.valueEq` / `filter.valueNe` /
`filter.valueGt` / `filter.valueGte` / `filter.valueLt` / `filter.valueLte`** — a
comparison of TWO independently resolved values (`$query`/`$fn`/`$param`/literal),
not tied to a record field. The canonical scenario "debit the account if the
balance >= the amount" now works directly:

```ts
import { write, filter, Query } from '@shamir/client';

const resp = await db.batch()
  .add('balance_check', Query.from('accounts').where(filter.eq('owner', 'alice')).build())
  .add('debit', write.insert('ledger', [{ kind: 'debit', amount: 40 }]), {
    // balance_check[0].balance >= 40 — a real comparison on data.
    when: filter.valueGte(filter.queryRef('balance_check', '[0].balance'), 40),
  })
  .add('decline', write.insert('ledger', [{ kind: 'decline', amount: 40 }]), {
    // The complementary condition: balance < 40.
    when: filter.valueLt(filter.queryRef('balance_check', '[0].balance'), 40),
  })
  .run();

resp.results.debit.skipped;   // false, if balance >= 40
resp.results.decline.skipped; // true,  if balance >= 40
```

`filter.isNull(field)` / `filter.isNotNull(field)` against a field that is
certainly absent from the schema remain a legitimate pattern inside `when` (a
presence/absence check as a guard, not a comparison of values).

### `switchCase` — several mutually exclusive branches

`batch.switchCase([...cases], defaultCase)` is syntactic sugar: it generates N
`QueryEntry` with complementary `when` filters (`case1` → `AND(NOT case1, case2)`
→ ... → `default = NOT any_case`), guaranteeing that EXACTLY one branch runs. The
branch conditions can use `filter.valueGte`/`filter.valueEq`/etc. (value
comparison) as well as `isNull`/`isNotNull` guards — both patterns are
legitimate, and the choice depends on whether there is real data to compare:

<!-- ts-declare playerId: string -->
```ts
const handles = db.batch()
  .add('rank_check', Query.from('players').where(filter.eq('id', playerId)).build())
  .switchCase(
    [
      {
        alias: 'gold',
        op: write.insert('tier', [{ name: 'gold' }]),
        condition: filter.valueGte(filter.queryRef('rank_check', '[0].score'), 90),
      },
      {
        alias: 'silver',
        op: write.insert('tier', [{ name: 'silver' }]),
        condition: filter.valueGte(filter.queryRef('rank_check', '[0].score'), 50),
      },
    ],
    { alias: 'bronze', op: write.insert('tier', [{ name: 'bronze' }]) },
  );
```

For an example with `isNull`/`isNotNull` guards (a presence check instead of a
value comparison) see `switch_three_branches_executes_exactly_one_over_real_wire`
in `crates/devtools/shamir-e2e/tests/batch/when.rs`.

### Cascading skip

If alias `A` is skipped (`when` gave `false`), and alias `B` has a
`DataFlow`/`Both` dependency on `A` (a real reference through `queryRef`, or `A`
is mentioned in the `when` of `B` itself), then `B` is skipped automatically too,
with status `skipped` and WITHOUT a "cannot resolve" error. This matches the usual
if/else intuition: code inside a branch not taken (including everything that reads
its output) simply does not run.

**A purely `after` dependency does NOT cascade** — `after` is the order of
execution, not access to data (see §"`$query`/`queryRef` vs `after`" above). If
`B after A` and `A` is skipped, `B` still runs (if `B` has no `when` of its own and
no `DataFlow`/`Both` edge to `A`) — just without an ordering guarantee, since there
is nothing left to order against. Details in the ADR
`docs/dev-artifacts/design/oql-03-conditional-execution-adr.md`, Decision 2.

### The `skipped` status in the reply

`resp.results[alias].skipped` is a boolean field (`false` by default, omitted on
the wire when `false`). Do not confuse the different states of an alias:

- **executed, has data**: `skipped: false`, `records: [...]`.
- **executed, 0 matches**: `skipped: false`, `records: []`, `stats` present (for
  example `records_scanned > 0`).
- **skipped by a `when` condition (its own or cascaded)**: `skipped: true`,
  `records: []`, no `stats`/`pagination`/`explain`. The alias still appears in
  `resp.execution_plan`/`resp.edge_provenance` (static artefacts of the plan,
  independent of the runtime skip decision).
- **filtered out by `returnResult: false` / `returnOnly`**: the alias is ABSENT
  from `resp.results` altogether — do not confuse it with `skipped: true`. These
  are two independent mechanisms: `when` decides whether the operation runs;
  `returnResult`/`returnOnly` decides whether its result gets into the reply.

### Loops: `for_each`

`for_each` is a data-dependent loop inside a batch: `over` resolves to a list
EXACTLY ONCE before the loop starts (it can be a `$query` column ref, a `$fn`
call, or a literal array), then the body (`inner`, an ordinary sub-batch with its
own scope) runs once for each element of the list, with the current element bound
to a named parameter (`bind_row`) — read inside the body through
`$param <bind_row>`. See the ADR
`docs/dev-artifacts/design/oql-04-loops-foreach-adr.md`.

A working example (the canonical scenario, a `$query` column ref as `over`) —
lifted from `for_each_over_query_column_ref_inserts_one_audit_row_per_order_over_real_wire`
in `crates/devtools/shamir-e2e/tests/batch/for_each.rs`:

```ts
import { filter, write, Query } from '@shamir/client';

const b = db.batch();
b.transactional();

// read the ids of all orders of the customer "alice" — a real $query
const ordersQ = b.add('orders_q', Query.from('orders').whereEq('customer_id', 'alice'));
const overRef = b.handle('orders_q').column('order_id'); // a $query column ref

// loop body: one INSERT into audit_log per order_id, order_id
// comes from the bind_row of the current iteration
const body = db.batch();
body.add('audit', write.insert('audit_log', [
  { order_id: filter.param('order_id'), note: 'audited' },
]));

b.forEach('loop', overRef, 'order_id', body);

const resp = await b.run();
resp.results.loop.value; // list of per-iteration results, one per order
```

Key guarantees and limitations:

- **`over` resolves once, not on each iteration.** If `over` is a function call
  with a non-deterministic result (`now()` and the like), it is evaluated once
  before the loop starts — the list of elements is fixed for the whole loop and is
  not recomputed at each step.
- **Iteration limit**: `BatchLimits.max_iterations` (default `1000`). For a
  dynamic `over` (for example a `$query` ref whose number of elements is not known
  in advance) exceeding the limit is an error raised BEFORE iteration 0 (the loop
  does not start partially).
- **Error semantics**: in a transactional batch a failure on any iteration rolls
  back the WHOLE batch (no partly applied iterations). Outside a transaction
  (autocommit) execution stops at the first failed iteration, but the previous
  iterations already applied are NOT rolled back.
- **Authorization is pessimistic.** The loop body is authorized once as a single
  template: a `for_each` with a write body requires a write grant regardless of
  the real number of iterations at runtime (even if there turn out to be 0).
- **Result shape**: the value of the loop alias is a list of per-iteration results
  (one map per iteration). Element-wise addressing like `@loop[i].alias[j].field`
  is NOT implemented today — deliberately deferred (see the ADR, Decision 2); if
  you need it right now, read `resp.results.loop.value` as an ordinary array on the
  client side.
- **The transaction repository** is also determined by the operations inside the
  body: a transactional batch may consist of a single `for_each` or sub-batch, and
  tables of different repositories in the body give the same error as outside.
- **The body takes part in the outer transaction**: the writes of each iteration
  and sub-batch (without its own `transactional`) belong to it, and its rollback
  undoes them all.
- **Performance**: `for_each` carries a
  real per-iteration overhead compared with a hand-written flat batch — about
  1.5–1.6x slower for a one-operation body (it grows slightly with N; it is not a
  fixed cost that amortizes). Use `for_each` when N is truly data-dependent or
  unknown when the query is written; if N is known and fixed in advance, a
  hand-generated flat batch will be faster.

## 3. Secondary indexes

Without an index each `where` scans the whole table (O(n)). An index speeds up
specific access patterns. It is created with `ddl.createIndex`:

### Regular (hash) index

Speeds up a `filter.eq` lookup by a field:

```ts
import { ddl } from '@shamir/client';

await db.run(ddl.createIndex('name_idx', 'users', [['name']]));
```

After this `filter.eq('name', 'Bob')` goes through the index — O(log n) instead of
a full scan.

### Unique index

The same as a regular one, plus a constraint: a duplicate in the field → an error.

```ts
await db.run(ddl.createIndex('email_idx', 'users', [['email']], { unique: true }));
```

### Get-or-create: `insert … on_conflict select`

If a record already exists under the unique index, return the existing row and
write nothing; otherwise an ordinary insert:

```ts
const result = await db.run(
  write.insert('tags', [{ name: 'gold' }]).onConflictSelect(['name']),
);
const rows = result.records; // a row with `_id`: new or already existing
```

`target` is exactly the set of fields of the unique index (or a unique schema
field); each record must carry the `target` fields. Duplicates of one `target`
within one operation collapse to the first record; the reply rows are in input
order. With implicit execution a concurrent insert of the same new `target` is
closed by a bounded server-side retry (everyone gets the same `_id`); inside an
interactive transaction a concurrent winner makes `commit` fail with
`unique_violation`.

In Rust — `insert("tags").on_conflict_select(..)`. The difference from `upsert`:
that one changes the passed fields of the existing record and leaves the rest
(`DO UPDATE`), while `on_conflict select` returns the existing row and writes
nothing (`DO SELECT`).

### Sorted index (for ranges, sorting, MIN/MAX)

The key difference: **values are stored in order**. This gives O(log n) for:

* ranges: `between`, `gt`/`gte`, `lt`/`lte` on one field;
* `orderByAsc` / `orderByDesc` + `limit` — the first or last K without a full sort;
* `select.min` / `select.max` — O(1) from the start or end of the index.

```ts
await db.run(ddl.createIndex('score_idx', 'users', [['score']], { sorted: true }));
```

> `unique: true` + `sorted: true` together is **forbidden**.
> A sorted index is one scalar field only.

### Which index for which query

| Query pattern | Index needed |
|---|---|
| `filter.eq('email', …)` | regular or `unique` on `email` |
| `filter.between('age', …)` | `sorted` on `age` |
| `orderByDesc('score')` + `limit(10)` | `sorted` on `score` |
| `select.min('score')`, `select.max('score')` | `sorted` on `score` |

## 4. Ranges, sorting, limits

### BETWEEN + sorted index

```ts
const rows = await db.query('users')
  .where(filter.between('age', 30, 35))
  .rows();
```

With a sorted index on `age` — a scan from 30 to 35, O(log n + K), where K is the
number of matching records.

### ORDER BY + LIMIT

```ts
const rows = await db.query('users')
  .orderByDesc('score')
  .limit(10)
  .offset(0)
  .rows();
```

* `orderByAsc(field)` / `orderByDesc(field)` — sorting by one field.
* The order of rows without an explicit `orderByAsc` / `orderByDesc` is not a contract; if order matters, set the sorting explicitly.
* Rows with equal sort values (and rows without a value) follow the record id in the direction of the last element of `ORDER BY`: ascending for `ASC`, descending for `DESC`. The order is the same with an index and without one, in a transaction, when reading at a version and in cursors, so neighbouring pages neither lose nor repeat rows. `GROUP BY` groups have no id.
* With a sorted index on `score` the engine takes 10 records straight from the index — without sorting the whole table.

### What a read refuses

A read does not silently skip parts of a query: an unsupported combination is a validation error.

* `history`: rows go by version (the `order` of `history` itself). The query's `limit`, `offset` and `count_total` are applied after the `limit` of `history`. `ORDER BY`, `group_by`, `having`, aggregates, `distinct`, keyset pagination and `explain` are refused.
* `asOf`: `with_version` and `explain` are refused.
* `history` and `asOf` do not support vector search.
* `vector_similarity` without a ready index, inside `or`/`not`, and also in `delete`, `update`, `when` and a subscription is refused (see [06-search.md](./06-search.md)).
* Outside `having` a filter cannot refer to a `select` result; `_id` is not available in a filter. `computed` takes `cmp` from `eq`, `ne`, `gt`, `gte`, `lt`, `lte` without `expr_args`.
* A keyset key is only indexable scalars (not a list, not an object, not `NaN`). A cursor with `explain` is not created, and neither is one over a query with `limit`, `offset`, `page` or `after`: a cursor gives all rows.
* Keyset pagination `after` requires `ORDER BY` with one element for each key value and does not combine with `group_by`, aggregates or `distinct`.
* The `ORDER BY` of a grouped query names a grouping field (or a path inside it), a selected field or a selected result (`count`, `sum_price`, a client alias). A group has no `_id`.

### MIN / MAX

```ts
import { select } from '@shamir/client';

const qr = await db.query('users')
  .select([
    select.min('score', { alias: 'lo' }),
    select.max('score', { alias: 'hi' }),
  ])
  .ex();

const { lo, hi } = qr.records[0];
```

With a sorted index — O(1): the first (min) and/or last (max) record is taken.

### Paging

```ts
// LimitOffset
const rows = await db.query('users')
  .limit(25)
  .offset(25) // second page
  .rows();

// 1-based page helper
const rows2 = await db.query('users').page(2, 25).rows();

// With a count of all records
const qr = await db.query('users')
  .where(filter.gte('score', 50))
  .limit(25)
  .offset(0)
  .countTotal()
  .ex();

const total = qr.pagination?.total_count; // needed for UI pagination
```

`countTotal()` returns the total number of records matching the query, not just the records remaining after the current page (needed for UI pagination). The result is in `qr.pagination.total_count`. For cursor queries with `count_total`, each page repeats this whole-query total.

## What is worth knowing already (a small dose)

* **An index is an overlay.** The data lives in the MVCC store; an index only
  speeds up access. After a crash it is restored from the WAL.
* **`Query.from` and `Query.withRepo`.** `db.query('users')` → the table `users`
  in the repository `main` (by default). If you need a table from another
  repository: `Query.withRepo('hot', 'sessions')`. Details on
  [floor 3](./03-storage.md).
* **The default `select` is `SELECT *`.** Leave it out until you need aggregates
  or projections.
* **FTS, vector and functional indexes** are a separate zoo, covered by
  [floor 6](./06-search.md). Here we do not touch `filter.fts`,
  `filter.vectorSimilarity` or `filter.computed`.

## Where next

| You hit… | Go up to |
|---|---|
| "data must not be lost, I need transactions" | [Floor 2 — Durability](./02-durability.md) |
| "several stores, backups, migrations" | [Floor 3 — Stores](./03-storage.md) |
| "I need full-text or vector search" | [Floor 6 — Search](./06-search.md) |
