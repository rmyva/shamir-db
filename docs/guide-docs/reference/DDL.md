# DDL reference

How to create, change and drop the things that hold data: databases, repositories,
tables, indexes, schema rules, functions and rights. Reading and writing data is in
the [OQL reference](OQL.md).

- [How things nest](#how-things-nest)
- [Rules for all DDL](#rules-for-all-ddl)
- [Databases](#databases)
- [Repositories](#repositories)
- [Tables](#tables)
- [Retention](#retention)
- [Indexes](#indexes)
- [Schema rules](#schema-rules)
- [Functions and validators](#functions-and-validators)
- [Users, groups and rights](#users-groups-and-rights)
- [Looking at what exists](#looking-at-what-exists)
- [Changing a live application](#changing-a-live-application)
- [Other administration](#other-administration)
- [All operations by name](#all-operations-by-name)

DDL operations are objects, like every other request. They are sent alone with
`db.run(op)`, or inside a batch. The shell has a command for each. In the examples
`client` is a connected client and `db` is `client.db('shop')`:

```ts
import { ddl, admin, write, Batch } from '@shamir/client';
```

## How things nest

```
server
└── database            shop
    └── repository      main          its own journal, transactions and field names
        └── table       orders
            ├── index   by_total
            └── schema rule  total: int, required
functions, users, groups              belong to the server
```

A table is addressed by repository and name. `main` is meant when no repository is
given. A transaction works inside one repository, so tables that change together
belong in one.

## Rules for all DDL

1. **DDL is not part of a transaction.** It takes effect at once and is not rolled
   back with the batch it stands in.
2. **Order it yourself.** Nothing flows from `createTable` into an insert, so say
   `after`:

   ```ts
   await db.batch()
     .add('table', ddl.createTable('users', { if_not_exists: true }))
     .add('first', write.insert('users', { name: 'Ann' }), { after: ['table'] })
     .run();
   ```

3. **Destructive operations are signed.** The server refuses them without a tag made
   from the session (`hmac_required`), so a stray request cannot drop a table. The
   clients make the tag: pass the connected `client` as the first argument, or use
   the short forms `db.dropTable(…)`, `db.dropIndex(…)`, `db.dropRepo(…)`,
   `db.dropDb(…)`. The shell asks for `yes`, or takes `--yes`.
4. **`if_not_exists` and `if_exists`** turn "exists already" and "is not there" into
   a success. The answer says which it was: `created`, `existed`.
5. **A new object is private to its creator** (mode `0700`) until somebody opens it.

## Databases

| Operation | TypeScript | Shell | Right needed |
|---|---|---|---|
| create | `ddl.createDb('shop', { if_not_exists })` | `db create shop` | write on the server root |
| rename | `ddl.renameDb('shop', 'store')` | `db rename shop store` | write on the database |
| drop | `ddl.dropDb(client, 'shop', { cascade, if_exists })` | `db drop shop --cascade` | write on the database |

A new database is empty: create a repository next. Without `cascade` a database that
still holds repositories is not dropped.

```ts
await client.db('default').run(ddl.createDb('shop'));
await db.run(ddl.createRepo('main'));
```

## Repositories

| Operation | TypeScript | Shell | Right needed |
|---|---|---|---|
| create | `ddl.createRepo('main', { engine, durability, if_not_exists })` | `repo create main` | write on the database |
| change durability | `ddl.alterRepo('main', {...})` | `repo alter main --file …` | write on the repository |
| rename | `ddl.renameRepo('main', 'core')` | `repo rename main core` | write on the repository |
| drop | `ddl.dropRepo(client, 'shop', 'main', { cascade })` | `repo drop main --cascade` | write on the repository |

**Engine**

| `engine` | After a restart |
|---|---|
| left out, or `'fjall'` | everything is there |
| `'hybrid'` | tables, indexes and rules are there, the rows are gone |
| `'in_memory'` | nothing is there |

**Durability.** What is not given follows the server configuration.

| Setting | Values | Meaning |
|---|---|---|
| `wal_commit` | `'buffered'`, `'synced'` | confirm after the write to the journal, or after it has reached the disk |
| `wal_retention_max_bytes` | bytes | how much journal is kept for replicas |
| `on_wal_retention_exceeded` | `'refuse_writes'`, `'declare_gap'` | what happens when that is not enough |
| `replication_serve` | `'durable'`, `'completed_reseed'` | what replicas may be given |

```ts
await db.run(ddl.createRepo('ledger', { durability: { wal_commit: 'synced' } }));
```

If the server demands `synced`, a repository or batch cannot ask for less.

## Tables

| Operation | TypeScript | Shell | Right needed |
|---|---|---|---|
| create | `ddl.createTable('orders', { repo, schema, retention, if_not_exists })` | `table create main orders [--file …]` | write on the repository |
| rename | `ddl.renameTable('orders', 'sales', { repo })` | `table rename main orders sales` | write on the table |
| drop | `ddl.dropTable(client, 'shop', 'main', 'orders')` | `table drop main orders --cascade` | write on the table |
| read cache | `ddl.setBufferConfig`, `ddl.alterBufferConfig` | `table buffer-set`, `buffer-alter` | see [Floor 3](../guide/03-storage.md) |

A table needs no columns: a record is a document and may have any fields. Rules can
be given at once; the table then appears with them or not at all:

```ts
await db.run(ddl.createTable('orders', {
  schema: [
    ddl.field(['number']).int().required().build(),
    ddl.field(['total']).int().required().min(0).build(),
    ddl.field(['state']).string().oneOf(['open', 'paid', 'void']).default('open').build(),
    ddl.field(['created_at']).int().autoNowAdd().build(),
  ],
  retention: { max_count: 10 },
}));
```

```json
{
  "schema": [
    {"path": "number", "type": "int", "required": true},
    {"path": "total", "type": "int", "required": true, "min": 0},
    {"path": "state", "type": "string", "one_of": ["open", "paid", "void"], "default": "open"},
    {"path": "created_at", "type": "int", "auto_now_add": true}
  ],
  "retention": {"max_count": 10}
}
```

- A table with schema rules cannot be renamed.
- A table another one points at with a `foreign_key` can be neither renamed nor
  dropped.
- `ttl_ms` of the read cache is the life of a cached copy. It never deletes data.

## Retention

How many old versions of a record are kept. The default is none, only the current
one; [reading the past](OQL.md#reading-the-past) needs more.

| Setting | Meaning |
|---|---|
| `max_count` | keep at most this many old versions of each record |
| `max_age_secs` | drop versions older than this |
| `min_count` | but always keep this many, whatever their age |

The age of a version counts from the time it was replaced. A read as of a point
whose versions have been removed is refused (`as_of_below_history_floor`).
After a restart, a table that keeps only the current version recovers its
floor rounded up to the next block ceiling, so an explicit read as of a point
below that ceiling may be refused — at the latest committed version too —
until enough versions are written for the block to pass; `Latest` reads are
unaffected. A purge reclaims only through the watermark captured when it
started; an ordinary subscriber whose resume meets changes covered by that
watermark receives a required `Gap` frame, retried a bounded number of times
before the subscription ends.

```ts
await db.run(ddl.setRetention(client, 'shop', 'orders', { max_age_secs: 30 * 86400, min_count: 1 }));
await db.run(ddl.purgeHistory(client, 'shop', 'orders', ddl.olderThanAge(90 * 86400)));
```

Shell: `table retention`, `table purge`. Both need the owner of the table or a
superuser. A replica does not take the policy from its leader: set it there too.

## Indexes

| Kind | TypeScript | Shell `index create main t NAME …` |
|---|---|---|
| hash | `ddl.createIndex('n', 't', [['email']])` | `--field email` |
| unique | `… , { unique: true })` | `--field email --unique` |
| sorted | `ddl.createIndex('n', 't', [['total']], { sorted: true })` | `--field total --sorted` |
| sorted, with stored fields | `… , { sorted: true, include: [['state']] })` | `--field total --sorted --include state` |
| full text | `… , { index_type: 'fts', fts_tokenizer: 'stemmed_en' })` | `--field body --kind fts --tokenizer stemmed_en` |
| of a function | `… , { index_type: 'functional', functional_op: 'lower' })` | `--field email --kind functional --func lower` |
| vector | `… , { index_type: 'vector', vector_dim: 384, vector_metric: 'cosine' })` | `--field embedding --kind vector --dim 384 --metric cosine` |

Rename with `ddl.renameIndex(table, from, to)`, drop with
`db.dropIndex(repo, table, name)`. All three need write on the table.

### Which index answers what

| Filter or order | Index |
|---|---|
| `eq` | hash, unique or sorted on the field |
| `between`, `gt`, `gte`, `lt`, `lte` | sorted |
| `orderBy` with `limit` | sorted on the first key |
| `select.min`, `select.max` | sorted |
| `fts` | fts. Without it the table is scanned |
| `computed` | functional with the same function |
| `vectorSimilarity` | vector. Without it the read is refused |
| `onConflictSelect` | unique on exactly these fields |

A `limit` without `orderBy` and `countTotal` stops reading rows once the page is
full. `query.explain()` shows what the planner chose.

### Limits of indexes

- `unique` and `sorted` cannot be combined. A sorted index has one field; hash and
  unique ones may have several.
- One vector index per table. All its vectors have the same length.
- There are no partial, TTL or geographic indexes.

> **Building an index on a table in use.** Only the hash kind is built while writes
> go on. A unique, sorted, full text, functional or vector build holds back every
> write to the table until it is done, and that can take minutes on a large table.
> Create these indexes before loading the data, or in a maintenance window. Do not
> set a request timeout shorter than the build: the build would go on without you.

**Tokenizers:** `whitespace`, `unicode`, `ngram2` … `ngram9`, `stemmed_<language>` for
18 languages. **Metrics:** `cosine`, `l2`, `dot`. `vector_quantization: 'sq8'` needs
roughly a third of the memory and loses about 2 % of recall@10 (measured on 1,200
vectors of 128 numbers). Details: [Floor 6](../guide/06-search.md).

## Schema rules

Rules are optional and are checked on every write. A write that breaks one is
refused; rows that were there before are not checked again.

| Operation | TypeScript | Shell |
|---|---|---|
| replace all rules | `ddl.setTableSchema('orders', rules, { expectedVersion })` | `schema set main orders --file …` |
| add or replace one | `ddl.addSchemaRule('orders', rule)` | `schema add main orders --file …` |
| remove one | `ddl.removeSchemaRule('orders', …)` | `schema remove main orders total` |
| read | `ddl.getTableSchema('orders')` | `table schema main orders` |

Only the owner of the table or a superuser may change its rules. The right to write
data is not enough.

TypeScript and Node schema reads preserve field names and expressions, so rules
can be sent back as-is. A literal document default has no named-form representation
and is explicitly refused there. A whole-number float in a schema read is
`float(n)`: it coerces and prints like its numeric value, but is a wrapper, not
strictly equal (`===`) to a primitive number.

Rust rules read online as a `SchemaGetReceipt` keep numeric field ids tied to the
database, repository and dictionary incarnation they came from. They can be set again
only in that same scope. A cross-database or cross-repository use is refused before
sending. If the client's refreshed cache already knows that the dictionary was
replaced, it also refuses locally before sending. If the server first detects a stale
cached dictionary on the request, it returns `dictionary_mismatch`; `execute_named`
does not retry a batch carrying typed schema rules. Read the schema again in the
destination scope and build new typed rules, or use the offline name-based
request/reply (`NamedReply` parses its reply) instead of typed receipt rules.

A rule names a field, its type and what must hold. Types: `string`, `int` (signed 64
bit), `f64`, `bool`, `bin`, `list`, `map`, `any`.

| Builder | JSON key | Meaning | For types |
|---|---|---|---|
| `.required()` | `required` | the field must be there | all |
| `.nullable()` | `nullable` | null is allowed | all |
| `.min(n)`, `.max(n)` | `min`, `max` | bounds, included | `int`, `f64`, `any` |
| `.len(n)`, `.minLen(n)`, `.maxLen(n)` | `len`, `min_len`, `max_len` | length | `string`, `list`, `map`, `any` |
| `.unsigned()` | `unsigned` | not negative | `int`, `any` |
| `.arrayOf('string')` | `array_of` | type of the members | `list` |
| `.oneOf([...])` | `one_of` | one of these values | all |
| `.format('email')` | `format` | `email`, `url`, `uuid`, `date` | `string`, `any` |
| `.compare(['from'], '<=')` | `compare` | compared with another field | `string`, `int`, `f64`, `bool`, `any` |
| `.scalar('my_check')` | `scalar` | a registered function decides | all |
| `.default(v)` | `default` | stored if the field is absent on insert | all |
| `.autoNowAdd()` | `auto_now_add` | time of the insert, in nanoseconds | `int`, `any` |
| `.autoNow()` | `auto_now` | time of the last write, in nanoseconds | `int`, `any` |
| `.unique()` | `unique` | no two records with this value | all |
| `.foreignKey('users', 'email', { onDelete, onUpdate })` | `foreign_key` | the value exists there | all |

- `unique` needs a hash or unique index on the field first, `foreign_key` one on
  the field it points at. A new table has no indexes, so add these rules after
  creating them.
- A `unique` rule asks that index about each new value. If the index is dropped
  later, the rule still holds, but every insert reads the whole table: keep the
  index for as long as the rule.
- `default`, `autoNow` and `autoNowAdd` work on top-level fields.
- A table that points at itself cannot delete in `cascade`.
- A rule the server could not enforce is refused with `bad_schema`; nothing is
  stored that would silently do nothing.
- A decimal has no type of its own: keep it as text or as a scaled integer.

**Foreign keys** point at one field of a table in the same repository. When the
parent changes:

| Action | On delete | On update |
|---|---|---|
| `restrict` | refuse while children exist. Default for `onDelete` | refuse |
| `cascade` | delete the children | give them the new value |
| `set_null` | empty the field of the children | the same |
| `no_action` | do nothing | do nothing. Default for `onUpdate` |

An upsert that changes the key is an update. If other tables refer to the children,
the rules go on from table to table; one `restrict` on the way refuses the whole
command.

```ts
await db.run(ddl.createIndex('users_email', 'users', [['email']], { unique: true }));
await db.run(ddl.addSchemaRule('orders',
  ddl.field(['customer']).string().required().foreignKey('users', 'email', { onDelete: 'restrict' }).build()));
```

## Functions and validators

A function runs inside the server as a WebAssembly module. A validator is a function
that sees each write to a table before it is stored and can refuse it.

| Operation | TypeScript | Shell |
|---|---|---|
| create from a `.wasm` file | `ddl.createFunction('f', { wasm: base64 })` | `function create f --file f.wasm` |
| create from `shamir` source | `ddl.createFunction('f', { source, lang: 'shamir' })` | `function create f --file f.shamir --lang shamir` |
| check only | `ddl.checkFunction({...})` | `function check --file …` |
| drop, rename | `ddl.dropFunction('f', { signer: client })`, `ddl.renameFunction` | `function drop`, `function rename` |
| create a validator | `ddl.createValidator('v', { wasm })` | `validator create v --file v.wasm` |
| attach it | `ddl.bindValidator('v', 'orders', ['insert', 'update'], 100, { db: 'shop' })` | `validator bind v main orders --on insert,update` |

```ts
await db.run(ddl.createFunction('vat', {
  lang: 'shamir',
  source: '@entry scalar vat() -> i64 { return 21; }',
}));
```

- `security: 'definer'` runs the function with the rights of its owner instead of the
  caller. It lets people reach data only through the function.
- Over the network, uploading modules and binding validators takes a superuser.
  Compiling `shamir` source takes the execute right on `compiler://`.
- After an upgrade of the server create `shamir` functions again from their source: a
  stored module keeps the compiler it was made with.
- Writing functions: [Floor 5](../guide/05-functions.md).

## Users, groups and rights

Rights work like files in Unix. Every database, repository, table and function has
an owner, a group and a mode such as `0750`: what the owner, the group and everybody
else may do.

| Bit | On a table | On a database or repository |
|---|---|---|
| `r` | read | list what is in it |
| `w` | insert, change and delete records; create indexes; rename or drop the table | create things in it; rename or drop it |
| `x` | — | pass through to what is inside |

To let somebody work with one table give them three things: `r-x` on the database,
`--x` on the repository, and the rights on the table.

```ts
await client.createScramUser('ann', 'a long passphrase', []);
const annId = await client.resolvePrincipal('ann');
await Batch.create('team')
  .add('group', admin.createGroup(client, 'sales'))
  .add('ann', admin.addGroupMember(client, admin.groupName('sales'), annId), { after: ['group'] })
  .execute(client, 'shop');
await Batch.create('open')
  .add('db', admin.chmod(client, admin.refDatabase('shop'), 0o755))
  .add('repo', admin.chmod(client, admin.refStore('shop', 'main'), 0o711))
  .add('table', admin.chmod(client, admin.refTable('shop', 'main', 'orders'), 0o770))
  .execute(client, 'shop');
```

`admin.chgrp(client, resource, groupId)` gives the table to the group. In the shell:
`user create`, `group create`, `group add`, `chmod shop/main/orders 770`,
`chown`, `chgrp`, and `rights show PATH` to look. `chmod`, `chown` and `chgrp` take a
superuser.

Everybody who may work with one table of a repository sees the **names** of all
fields of that repository, though not the data. Keep tables whose field names are
secret in a repository of their own. The whole model: [Floor 4](../guide/04-access.md).

## Looking at what exists

| What | TypeScript | Shell |
|---|---|---|
| databases, repositories | `ddl.listDatabases()`, `ddl.listRepos()` | `db list`, `repo list` |
| tables, indexes | `ddl.listTables({ repo })`, `ddl.listIndexes('orders')` | `table list main`, `index list main orders` |
| one table | `ddl.describeTable('orders')` | `table describe main orders` |
| one repository | `ddl.describeRepo('main')` | `repo describe main` |
| functions, users | `ddl.listFunctions()`, `ddl.listUsers()` | `function list`, `user list` |
| who may do what | `admin.accessTree({ db: 'shop' })` | `group tree --db shop` |

## Changing a live application

Ship schema changes with the application as a numbered list of migrations. The
server remembers what it has applied and checks that the earlier ones have not
changed. A migration holds DDL only, goes forward only, and is never repeated blindly
after a lost connection: ask for its status first.

- TypeScript: [application schema migrations](../../../crates/client/shamir-client-ts/docs/SCHEMA_MIGRATIONS.md)
- Rust: [operations guide](../guide/07-operations.md#application-schema-migrations-rust-client)
- Shell: `schema-migration plan | apply | status`

## Other administration

These are sent the same way but do not define data, and are described where they are
used:

| What | Where |
|---|---|
| backup, logical export and import | [Floor 7](../guide/07-operations.md#8-backup) |
| open requests, transactions, cursors, sessions | [Floor 7](../guide/07-operations.md#поиск-и-отмена-зависшего-запроса) |
| replication profiles, publications, subscriptions | [Floor 8](../guide/08-interconnect.md) |
| folders of functions, export of a function | [Floor 5](../guide/05-functions.md) |

## All operations by name

Every operation a batch can carry, under the name used in errors, logs and the
[wire dictionary](../client-server-protocol-spec/wire-dictionary.json).

| About | Operations | Where |
|---|---|---|
| read and write | `from`, `insert_into`, `update`, `set` (upsert), `delete_from`, `changes_since` | [OQL](OQL.md) |
| combine | `batch`, `for_each`, `call` | [OQL: batches](OQL.md#batches), [calling functions](OQL.md#calling-functions) |
| live queries | `subscribe`, `unsubscribe` | [OQL: live queries](OQL.md#live-queries) |
| databases | `create_db`, `rename_db`, `drop_db` | [Databases](#databases) |
| repositories | `create_repo`, `rename_repo`, `alter_repo`, `drop_repo` | [Repositories](#repositories) |
| tables | `create_table`, `rename_table`, `drop_table`, `set_buffer_config`, `alter_buffer_config`, `get_buffer_config` | [Tables](#tables) |
| history | `set_retention`, `purge_history` | [Retention](#retention) |
| indexes | `create_index`, `rename_index`, `drop_index` | [Indexes](#indexes) |
| schema rules | `set_table_schema`, `add_schema_rule`, `remove_schema_rule`, `get_table_schema` | [Schema rules](#schema-rules) |
| functions | `create_function`, `alter_function`, `rename_function`, `drop_function`, `check_function`, `describe_function`, `export_function`, `create_function_folder`, `rename_function_folder` | [Functions and validators](#functions-and-validators), [Floor 5](../guide/05-functions.md) |
| validators | `create_validator`, `rename_validator`, `drop_validator`, `bind_validator`, `unbind_validator`, `list_validators` | [Functions and validators](#functions-and-validators), [Floor 5](../guide/05-functions.md) |
| users and roles | `create_user`, `drop_user`, `grant_role`, `revoke_role` | [Users, groups and rights](#users-groups-and-rights) |
| groups and rights | `create_group`, `rename_group`, `drop_group`, `add_group_member`, `remove_group_member`, `chmod`, `chown`, `chgrp`, `access_tree` | [Users, groups and rights](#users-groups-and-rights) |
| looking | `list`, `describe_table`, `describe_repo` | [Looking at what exists](#looking-at-what-exists) |
| application migrations | `application_schema` | [Changing a live application](#changing-a-live-application) |
| backup and export | `start_backup`, `backup_status`, `cancel_backup`, `start_export`, `export_status`, `cancel_export` | [Floor 7](../guide/07-operations.md#8-backup) |
| what is running | `list_activity`, `cancel_request`, `cancel_tx`, `cancel_cursor_admin`, `list_shape_stats`, `reset_shape_stats` | [Floor 7](../guide/07-operations.md#поиск-и-отмена-зависшего-запроса) |
| log, audit log and metrics of the server | `read_log`, `read_audit`, `server_metrics` | superuser only; [Floor 7](../guide/07-operations.md#лог-аудит-и-метрики-запросом) |
| replication | `create_replication_profile`, `drop_replication_profile`, `create_publication`, `drop_publication`, `list_publications`, `create_subscription`, `alter_subscription`, `drop_subscription`, `list_subscriptions`, `replication_status` | [Floor 8](../guide/08-interconnect.md) |
| journal kept for a replica being seeded | `list_journal_holds`, `cancel_journal_hold` | [Seeding a replica](../guide/09-seed-recovery.md) |
| field names | `interner_dump`, `interner_touch` | used by the clients themselves |
