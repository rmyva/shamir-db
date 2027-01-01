# The named form of requests and replies

A named request is the JSON text of one `DbRequest`: the object the TypeScript builders make with
`.build()`, with field names instead of ids and labels instead of slots. This crate turns it into the
numeric MessagePack every client sends, which the server checks with `decode_db_request` like any other request.

```
server::parse(bytes)         the form is checked, by `decode_db_request` too; nothing is resolved yet
NamedRequest::wanted()       the field names per repository, each to read or to register
NamedRequest::encode(names)  numeric MessagePack, the scope table included
```

The crate has no dictionary and no I/O. The caller resolves the names between the two steps. A request the
decoder of the server refuses never gets that far, so no name is registered for it.
Sections 1 to 10 describe requests, sections 11 to 16 the replies, section 17 the other half: a program without a
server that writes the one and reads the other.

## 1. Shape

1. `op` names the request; its other members stand beside it. Names are the `wire` names of
   `wire-dictionary.json`.

   ```json
   {
     "op": "execute",
     "query_version": 5,
     "db": "app",
     "batch": {
       "id": 1,
       "queries": {
         "adults": {
           "from": "users",
           "where": {"op": "gte", "field": ["age"], "value": 18}
         }
       }
     }
   }
   ```

2. The form is strict. An unknown member, a member given twice, a missing member, a value of another
   type and a number where a name belongs are refused with the place: `$.batch.queries.adults.where.field[0]`.
3. A member the dictionary gives a default may be left out. Three differ from the dictionary:
   1. `return_all` of a batch is `false` when it is left out, as in the TypeScript client, so that
      `return_result` of each operation decides (itself `true` when left out).
   2. `query_version` has to be written, and only the version the server takes is accepted: 5.
   3. `direction` in `order_by` may be left out and is `asc` then; the wire always has it.

   `null` is a value only for a member that is an option, where it says what leaving the member out says. In three
   places it says something of its own:

   | Member | `null` | Left out |
   |---|---|---|
   | `default` of a schema rule | null is stored | there is no default |
   | `input` of an aggregate | null is read in every row, so that `count` gives 0 | the records or the `field` are read |
   | `ttl_ms` of `alter_buffer_config` | the time limit is taken away | the time limit stays |

   In a step of a migration the server refuses a rule with the default null.

   An option without a default has to be written, `null` included, where leaving it out would do more:

   | Member | `null` |
   |---|---|
   | `group` of `chgrp` | takes the group away |
   | `session` of `kick_sessions` | ends every session of the user |

   The others may be left out: `hmac` (not confirmed, the server refuses what needs it) and `for_user` of
   the key requests (the user of the session). The members below have a default and widen the operation when
   they are left out. The builders of both clients leave them out too, so they are accepted:

   | Left out | The operation reaches |
   |---|---|
   | `where` of `update` | every record of the table (`delete_from` needs its `where`) |
   | `repo`, `table` of a replication scope | the whole database, the whole repository |
   | `repo`, `table` of `start_export` | the whole database, the whole repository |
   | `filter` of a subscription source | every change of the table |
   | `events` of a subscription source | writes and deletions |
4. A table is `"users"` in the repository `main`, or `["archive", "users"]`.
5. Variants: `"serializable"` for one without members, `{"older_than_age": {"age_secs": 60}}` for one
   with members, and with a tag among its members where the type has one (`op` of a filter, `type` of a
   select item, `mode` of a page and of `visibility_wait`, `kind` of `temporal`, `list`, `variant` of
   `repl`). The operations of a migration are `{"operation": "create_index", "payload": {...}}`.
6. An operation of a batch names itself by one member: `from`, `insert_into`, `update`, `set`,
   `delete_from`, `create_table` and so on. Two of them in one entry are refused, except `set` inside
   `update`. Where the member carries no data of its own it is `true`: `{"list_publications": true}`,
   `{"list_activity": true, "scope": "own", "kind": "all"}`. Beside the operation may stand
   `return_result`, `after`, `when` and `abort_on_skip`.

   `read_log`, `read_audit` and `server_metrics` ask the server about itself, for example
   `{"read_log": true, "source": "file", "min_level": "warn", "substring": "refused"}`. Their filters are texts and
   no field names, so no repository is declared for them. Each of them is the only operation of its batch and
   has a reply of its own kind. A `continuation` that is refused with `cursor_expired` is left out of the next
   request, which begins again.
7. Aliases are names. A decimal number is refused as an alias, because it would read as a slot; a leading
   `@` is no part of an alias, neither where it is given nor where it is used. `after`, `return_only`,
   `$query` and `$param` name aliases of the same body only. The order of `queries` is the order of the
   operations.
8. `id` of a batch is an unsigned number. A text is accepted and stays with the caller: the wire gets 0.
   `name` of a batch is a label of the caller and is not sent.

## 2. Limits

| What | Limit |
|---|---|
| Text of the request | 16 MiB |
| Nesting | 256 levels |
| Values and member names together | 2,097,152 |
| Steps of all `$query` paths together | 2,097,152 values: `[]`, `count` and `_id` are one each, a name and `[3]` three |
| Operations of one body, its bindings, its `return_only` | 1,000 each |
| Repositories of the request | 1,000 |
| Operations inside each other (`batch`, `for_each`, a delivery) | 10 |
| Filters, values and expressions inside each other | 64 |
| Values inside a written record, a key, `one_of`, `functional_args` | 64 levels |
| A field name that is written | 256 bytes |

They are checked before anything of that size is built. One path has no limit of its own, as in the server and
in the TypeScript client. The numeric request holds at most 2,097,152 values as well, and there a literal of a
filter is three. The text is UTF-8 without a byte order mark.

## 3. Values and tags

A value JSON cannot carry exactly is an object with exactly one key, a tag:

| Tag | Holds | Example |
|---|---|---|
| `$i64` | an integer of `i64` | `{"$i64": "-9007199254740993"}` |
| `$u64` | an integer of `u64` | `{"$u64": "18446744073709551615"}` |
| `$big` | any integer | `{"$big": "1208925819614629174706176"}` |
| `$dec` | an exact decimal, no exponent | `{"$dec": "0.10"}` |
| `$f64` | a float | `{"$f64": "5"}`, `{"$f64": "-0"}`, `{"$f64": "NaN"}` |
| `$bin` | bytes, base64url without padding | `{"$bin": "AQID"}` |
| `$set` | the elements of a set | `{"$set": [1, 2]}` |
| `$map` | a user map | `{"$map": {"$fn": "just a text"}}` |

1. A plain number is an integer within +-(2^53-1) or has a fraction. `5` is the integer. `5.0`, `1e3` and
   `-0` are refused as values, because JSON readers disagree about them: the float is `{"$f64": "5"}`. A
   member whose type is a float (`query` of `vector_similarity`, `oversample`) takes every form of a
   number.
2. An integer beyond +-(2^53-1) needs a tag. `$i64`, `$u64` and `$big` take texts in the one decimal form:
   no sign `+`, no leading zeros. A tag may stand wherever its type is asked for, also in members such as
   `tx_handle` or `expected_version`.
3. A user map is written with `$map` if it has exactly one key that starts with `$`, or if it has any of the
   keys `$fn`, `$query`, `$expr`, `$cond`, `$param`, `$event`, whatever else it holds. Without `$map` such a
   map is read as a tag or an expression, or refused, never stored as data:
   `{"$query": "adults", "path": "[0].name"}` runs, `{"$fn": "x", "note": 1}` is refused. Any other map needs
   nothing. `$map` holds for one map, not for the maps inside it. The server itself refuses an inserted
   record that has one of these six names or `$ref` as a key at any depth; `update` and `set` store it.
4. Bytes are only `$bin`: 16 bytes for `key` of `get_record` and for a dictionary incarnation. A checksum of
   a migration may also be an array of 32 numbers. Record ids elsewhere stay texts.

What becomes of a value depends on its place:

| Value | Stored in a record | Compared in a filter | Other expression places |
|---|---|---|---|
| `$u64` above `i64` | unsigned integer | its decimal text | refused |
| `$big` beyond 64 bits | refused | its decimal text | refused |
| `$dec` | its text | its text | its text |
| `$f64` that is not finite | refused | refused | refused |
| `$set` | refused | refused | refused |
| a map, `$map` | a map, its keys are field names | refused | refused |

The wire has no decimals, no sets and no integers beyond 64 bits, so nothing here could be sent exactly.

A filter has no literal for `$u64` above `i64`, `$big` beyond 64 bits and `$dec`. Their text stands for them, and
this is what it matches:

| Stored value | `eq`, `in` | `gt`, `gte`, `lt`, `lte`, `between` |
|---|---|---|
| an integer above `i64` | the same integer | by value; a text with a fraction never matches |
| a text | the same text, `"5"` is not `"5.0"` | in the order of texts, `"9.5"` comes after `"10.0"` |
| anything else, smaller numbers too | never | never |

So `{"op": "lt", "field": ["n"], "value": {"$u64": "18446744073709551615"}}` does not find `n: 5`, although 5
is less, while `ne` and `not_in` find it. Smaller numbers are compared with a plain number, `$i64` or `$f64`.

## 4. Field names

1. A path is an array of names, `["address", "city"]`. Where a field is addressed, one name may stand
   alone: `"age"` is `["age"]`. A name is never read as a number, `"42"` is the field `42`. Fields of an
   index, paths of schema rules and grouping keys are always arrays.
2. The record id is `{"identity": true}`. The server takes it in `select`, `order_by` and `returning`, not in a
   condition.
3. In `order_by` and `having` a single name is first looked up among the output columns: the `alias` of a
   select item, or the label it has without one (the last part of a field, `count`, `sum_total`, the name of
   a function, `expr`). A column that shows a field under its own name is that field. Two columns of one
   label are refused, also when one of them is a grouping key, whose label is the last part of its path: the
   server would fill both with one of the values. A key that is selected as a field has the label of that
   column. The label stays with the caller, the wire has its number. `{"type": "all"}` is the
   whole record and stands alone, without other columns.
4. Keys of maps in records are field names at any depth, also those of a map in the `key` of a page, in
   `one_of` and in `functional_args`.

## 5. Expressions

| Expression | Meaning |
|---|---|
| `{"$ref": ["age"]}` | a field of the row |
| `{"$fn": "NOW"}`, `{"$fn": {"name": "math/abs", "args": [1]}}` | a function |
| `{"$expr": {"op": "add", "args": [1, 2]}}` | an operator |
| `{"$cond": {"if": {"op": "exists", "field": ["age"]}, "then": 1, "else": 2}}` | a choice |
| `{"$query": "adults", "path": "[0].name"}` | a result of another operation of this body |
| `{"$param": "row"}` | a binding of the body this operation is in |
| `{"$event": "commit_version"}` | a part of the event, in a subscription: `table`, `op`, `key`, `commit_version` |

1. They stand in filters, in arguments of functions and calls, in the `input` of an aggregate, in `bind`, in
   `over`, in the `default` of a schema rule, and as values of records that are written. A place that takes only data (`key` of a page, `one_of`, `functional_args`) refuses them.
2. In a written record `$ref` is readable only as an argument of a `$fn`.
3. The path of `$query`: `[]` every row, `[3]` one row, `.name` a column or a field, `_id` the record id,
   `count` the number of records. A leading `records` changes nothing. In a nested `batch` the path begins
   with an alias of it, in a `for_each` with `[turn].alias`. Names in it belong to the repository of the
   operation that is read. `records` and `count` have this meaning only before a row: `[0].count` is the field
   `count`. `_id` has it only in the row itself, and a column with that label comes first.

## 6. Names nobody has written

`wanted()` lists, per repository, every field name and its use.

1. `Read`: the whole request only reads. A name without an id becomes a reserved id no dictionary issues, one
   for each name of a repository, so it matches nothing.
2. `Write`: something in the request writes, so all of its names count as written, as the clients do it. The
   caller registers the missing ones under the rights of the user. A name that still has no id is refused by
   `encode` with its place. A name no dictionary takes is refused by `parse`: an empty one, `*`, one with a
   NUL or with more than 256 bytes. How many names one request may register is for the caller to decide; here
   only the limits of section 2 bound them.
3. Names in a subscription are always `Write`: it is compiled once and would never match a name registered
   later.
4. A read of the full history asks for `_version` and `_ts` too: the server adds these members only when they
   have ids.

A repository without names is still listed: it has to be declared. The scope table is made from the
incarnations the caller gives; a request never carries `scopes` itself. A repository the caller does not know,
such as one this very batch creates, is left out and judged by the server. `create_cursor` and `get_record`
need theirs. An operation with a member `repo` that is left out addresses `main`, and its dictionary is asked
for where ids are sent or come back, as in the reply of `describe_table`, `get_table_schema` and
`changes_since`. The condition `when` belongs to the repository of its operation; an operation that names none
belongs to `main`.

## 7. `hmac`

`hmac` is an opaque text: it is passed on as it is and neither checked nor made here. What it has to hold is a
matter of the transport and is judged by the gate of the server.

## 8. What the clients know and this form does not

These are forms the TypeScript client makes on the way to the bytes. They carry ids and slots, which depend on
a dictionary the author of a text does not have, so they are refused: numbers in the place of names,
`{"repo": ..., "table": ...}`, `variant` in an entry of a batch, `{"output": 0}`, `output_slots`,
`records_idmsgpack` and `scopes`. The retired members `interner_epochs` and `result_encoding` are refused, too.

Functions whose arguments are keys or paths rather than values (`pick`, `omit`, `has_key`, `exists`,
`get_path`, `value_nav`) have no named form yet, neither here nor in TypeScript.

## 9. Refusals

`NamedError` has a `kind`, the `path` of the place and a `message` that says what was found and what was
expected; it shows at most 64 characters of the caller's text.

| Kind | Meaning |
|---|---|
| `Json` | the text is not JSON |
| `Limit` | one of the limits of section 2 |
| `Shape` | the form or a type is wrong, an alias or a label does not exist, no dictionary takes a name |
| `Name` | a field name or a repository has no id, a field id of a reply has no name |
| `Replaced` | only for a reply: the dictionary was replaced, see section 13 |
| `Internal` | the tables of this crate contradict themselves |

The place is `$` where only the decoder of the server knows the rule: it names members by their numbers.

## 10. Tables

`src/tables/text/wire.txt` is generated from `wire-dictionary.json` by `scripts/generate_tables.py`; a test
compares both. Where a member has a named form of its own, such as an alias for a slot, `src/tables/overrides.rs`
says so, each time with the reason; a test fails for an entry that says what the dictionary says. Requests and
replies are read by the same tables. `src/tables/text/replies.txt` has the types of the replies whose named form
has other words or another shape than the dictionary; a test fails for a type that is the same there, and for
a member that is missing here.

## 11. Replies

The reply to a named request is the JSON text of one `DbResponse`: the object the TypeScript client gives
its caller, with the exact values of section 3. Section 16 lists where it differs.

```
NamedRequest::reply_plan(names)     what the reply is named by; the names are those given to encode
ReplyPlan::db()                     the database whose dictionaries name the ids
wanted_ids(plan, bytes)             the field ids per repository that need a name
render(plan, bytes, ids, max_bytes) the outcome of the request, and the named JSON or why there is none
```

`bytes` is the numeric reply as the server sends it. The plan comes from the request, because the wire has
only slots: aliases of operations, labels of output columns, nested bodies, repositories, the table and the
names an operation was about. The caller reads the names between the two steps from the dictionaries whose
`incarnation` `wanted_ids` tells.

1. `kind` names the reply; its other members stand beside it. `error` is the one kind for a request that was
   refused or did not commit, see section 14:

   ```json
   {
     "kind": "batch",
     "response": {
       "id": 1,
       "results": {
         "adults": {
           "records": [{"_id": "8C2kCzsB2fJy9MiZos1mS", "name": "Ada", "age": 37}]
         }
       },
       "execution_plan": [["adults"]],
       "execution_time_us": 80
     }
   }
   ```

2. `results`, `execution_plan` and `edge_provenance` have the aliases of the request, without a leading `@`.
   An operation whose result was not asked for is not in `results`. `id` is that of the request, a text too.
3. A row is an object. `_id` is the record id; a field or a column of that name takes its place. A whole
   record has its field names, a projection the labels of section 4.
4. `value` of a result is the object of aliases of a nested `batch`, one such object per turn of a
   `for_each`, what a function returned, or the answer to a subscription:
   `{"subscriptionGrant": true, "sourcesCount": 1, "sub": 9}`, `{"unsubscribeGrant": true, "subId": 9}`.
5. An administrative operation gives one record: its members by the table all clients share
   (`ADMIN_REPLY_MEMBERS`), or its typed reply. The replies of exports, of `changes_since`, of migrations and
   of `replication_status` keep the number that tells them, `typedReply`. `chmod`, `chown` and `chgrp`
   repeat the resource in the form of the request. The rules of a table are written as `set_table_schema`
   takes them.
6. A member without a value is left out or `null`, as in the TypeScript client:
   1. left out in results, pages, explanations, transactions, activity, the log, the audit log, metrics, rules,
      settings of durability and receipts of schema changes;
   2. as the server sent it, left out or `null`, in the replies of backups, access rights, directories,
      functions, `describe_repo`, `describe_table`, subscriptions and publications, in stored catalogue rows,
      in the records of `changes_since` and in the answer to a `subscribe`;
   3. `null` in the others.
7. Members this version does not know are passed over; a variant it does not know is refused.

The `SubscribeGrant` in a successful named subscribe result may include optional `lineage_id` and `history_epoch`; compare both before trusting the stream. Refused grants have no identity. A per-alias refusal does not undo other operations, and later reactive push faults describe the push, not the original request outcome.

## 12. Values in replies

The tags are those of section 3, from the same table, and what `render` writes `parse` reads back to the same value.

1. An integer beyond +-(2^53-1) has the tag `$i64`, above the range of `i64` the tag `$u64`. A float with a
   fraction is a plain number, a whole one is `{"$f64": "5"}`, so that it does not come back as an integer.
2. A map that would read as a tag or as an expression stands in `$map`, by the rule of section 3. It holds
   for everything whose names the user chose: rows, maps in them, aliases.
3. The wire has no decimals and no sets, so `$dec`, `$big` and `$set` are never written.
4. `changes_since` changes name their `_id` as text and record values with field names. Non-record values and `repl` pull events stay `$bin`; the latter is a packed journal that a follower reads with each event's dictionary.
5. A changed `lineage_id` or `history_epoch` in `changes_since` means the repository history differs: reread/resynchronize tables rather than using the old cursor. `visible_through` is only a settlement sample and can be ahead while the recoverability clamp omits a buffered commit's event. Successful subscribe results may include this pair; compare it before trusting the stream.
6. A value of a function that is the name of a field is that name.
7. A document as the `default` of a schema rule is written with `$map`, but no request takes it there. A part
   of a default that has no named form is `{"$unnamed": "key"}`: the literal keys and paths of `has_key`,
   `pick`, `omit`, `exists`, `get_path` and `value_nav` (`key`, `path`), and references that mean nothing
   outside of a request (`query`, `param`, `event`). A request with this mark is refused, so such a rule is
   not set again without it.

7. `details` of an audit record is a MessagePack value of its own inside of the reply. It is written unpacked,
   with the names it has itself and the tags of this section; `null` says that the event tells nothing more.
   What is not exactly one value of texts, numbers, bytes, lists and maps with texts for keys, or is nested
   deeper than a reply may be, stays bytes: `{"$bin": "..."}`.

**`_id` is not a field.** It is the record id that stands beside the fields. In a written record the server
takes `_id` for a name like any other: a row that is sent back with it is stored with a field `_id`, and from
then on that field hides the record id in every reply. A program that writes rows back does it like this:

1. It takes `_id` out of the row and keeps it apart.
2. It gives the row without `_id` and addresses the record by a field of its own that is unique. The record id is
   refused in a condition; `get_record` reads a record by it:

   ```json
   {
     "update": "users",
     "where": {"op": "eq", "field": "email", "value": "ada@example.com"},
     "set": {"name": "Ada", "age": 38}
   }
   ```

3. It leaves tags as they are: `{"$f64": "5"}` and `{"$map": ...}` are the exact values.

## 13. Names of ids

1. An id is never written in the place of a name. An id without a name is refused with its repository, the
   incarnation and the id. The kind of the refusal says what helps:

   | Kind | What happened | What helps |
   |---|---|---|
   | `Name` | the id has no name in what was given | reading the dictionary again and calling `render` with it |
   | `Replaced` | the names are of another incarnation than the request declared | nothing: the same id is another field now |

2. The one exception is a fault: there the refusal matters more, see section 14.
3. `create_cursor` names the rows of all pages: keep its plan with the cursor and use it for the replies to
   `fetch_next`. The plan of `fetch_next` itself names no rows and has no database.

## 14. Refusals and what they leave

A request that was refused, and a transaction that was not committed, is an `error`:

```json
{
  "kind": "error",
  "code": "validation",
  "message": "Validation failed",
  "outcome": "not_applied",
  "retryable": false,
  "details": [{"code": "type_mismatch", "repo": "main", "path": ["age"]}],
  "fault": {
    "code": "validation",
    "faults": [{"code": "type_mismatch", "repo": "main", "path": ["age"]}]
  }
}
```

1. `code` is the word of the fault code, `message` what it means, in the words of the TypeScript client, with
   `(limit N)` when the fault has a limit. `details` are the refused fields, if there are any.
2. `outcome` is what this request left on the server, and what a program does next:

   | `outcome` | Meaning | What to do |
   |---|---|---|
   | `not_applied` | nothing of it: the server gives this answer before the first change, a transaction undid all of it, or the request only reads | send it again only when `retryable` is `true`; otherwise correct what `code` names first |
   | `applied` | all of it was written, only a later step failed | go on as after a success, and do not send it again |
   | `unknown` | some, all or nothing of it is in effect | read what it was to change, and send only what is missing |

   Read-only requests are `not_applied` for every code. An unknown code on a write is non-retryable and
   does not prove non-application; request effects determine the outcome. An unknown abort code does not
   change an aborted transaction's disposition. The cases below specify when a known code may be given
   before the first change and later, making the outcome `unknown`:

   1. A batch that is not transactional commits operation by operation, yet one error answers it all. Only the
      codes from before the first operation are `not_applied`: the version, the declared dictionaries, the
      database, the rights of an administrator, a node that only reads, a migration that runs or is in doubt.
      A batch that only reads and subscribes leaves nothing after any refusal.
   2. A transactional batch, and a single operation on records, apply as a whole. They are `unknown` for the
      codes of a commit whose end the server does not know (`wal_requires_reopen`, `wal_durability`,
      `internal`), for `cancelled` and `result_too_large`, and for `unknown_table` and `server_busy` when a
      `subscribe` stands beside a write: subscriptions start after the commit. After a `timeout` nothing is
      left: the deadline counts up to the commit.
   3. Administrative operations and requests have several steps and commit on their own, in a transaction too.
      `rename_index` can leave both indexes, `create_scram_user` a user without its roles, `drop_db` a part of
      the tables. They are `not_applied` for what is checked first: a missing right, a name that is taken or
      not there, a schema version that is another one.
   4. In an open transaction (`tx_execute`) the operations on records wait for the commit, so a refused batch
      is `not_applied` for every code this version knows. If it had already staged something, the transaction
      can only be rolled back: every later batch and the commit get `tx_rollback_only`. If it had staged
      nothing, the transaction goes on.
      `timeout`, `cancelled`, `tx_too_large` and `result_too_large` end it.
   5. `tx_commit` is `unknown` for `tx_not_found`: it may be the second try of a commit whose reply was lost.

   The outcome is that of the request that was answered. `already_exists` can be the work of an earlier try
   whose reply was lost. A per-alias subscription refusal reports only that subscription's refusal; other
   operations keep their own effects. A reactive fault in a subscription push concerns that push, not the
   original request's outcome.

3. `retryable` says that the same request can succeed later without anything else being done: at once or after
   a pause. It is `false` when a write may be in effect; operations that do no more when they run twice, such
   as `cancel_request`, are no writes here. It is also `false`
   1. when the request belongs to the leader (`read_only_replica` and its like);
   2. after a refused or failed `tx_commit`: the program begins a new transaction and repeats all of it, but
      not the administrative operations it sent by `tx_execute`, which have taken effect;
   3. in an open transaction, unless the batch only reads and the code is `server_busy`: a write may have been
      staged before the refusal, and then the transaction can only be rolled back;
   4. for requests whose challenge is used up (`change_password_verify`, `add_auth_key`).
4. A commit that did not happen or may not have, and a transactional batch that was rolled back, also have
   `transaction`: `tx_id`, `status` (`aborted`, `indeterminate`), `reason` or `error` as a code, `abort_code`,
   `snapshot_version`, `commit_version`. The results of such a batch are empty.
5. `fault` has all of the fault: `code`, `repo`, `path` as names, `op_trace` as aliases from the outer body
   inwards, `column` as a label, `row_index`, `iteration_index`, `grammar_member`, `numeric_limit`, `faults`.
6. What cannot be named keeps its number under another member: `repo_slot`, `op_slots`, `column_slot`. A path
   with an unknown field has `null` in its place, and `path_ids` has the ids of the whole path.
7. Unknown numeric codes are written as `unknown_fault(N)` without unknown member details. They stay non-retryable; reads are `not_applied`, writes follow request effects, and an unknown abort code does not make an aborted transaction's outcome unknown.

These replies refuse something and are no `error`:

| Reply | What tells it |
|---|---|
| `kind` `as_of_visibility_timeout` | the kind itself; it has `code`, `message`, `outcome`, `retryable` and `fault` like an `error` |
| `kind` `repl` with `variant` `error` | `fault_code`, a number: this reply is for a follower |
| the answer to a `subscribe` in a batch | `"subscriptionGrant": false` and the fault in `error`; the other operations ran |
| `kind` `ddl_op_status`, and `ddl_status` of a result | `state` or the member is `{"failed": {"fault": ...}}` |
| the replies of migrations | `error`, and `in_doubt_reason` in `in_flight` |
| `export_status`, `backup_status` | `failure`; `last_error` and `failed_stage` |
|| `not_found` for a known revoked key id after a lost revoke response | the revoke is complete; trimmed keys remain unusable, and internal audit ids have no operator API |
| a committed transaction with a warning | `error` and `fault` in the transaction or in the `receipt` of a result |
| an operation whose `when` did not hold | `"skipped": true` |

## 15. Limits of replies

| What | Limit |
|---|---|
| Text of the reply | `max_bytes`, checked while it is written |
| Nesting | 256 levels |

A reply that is cut off, has another type than its member, a number twice or a length it does not hold is
refused with the place. Nothing is allocated by a declared length. The kinds of `NamedError` are those of
section 9.

**An error of `wanted_ids` or `render` is not a refusal of the request: by then it has run.** `render` tells its
`outcome` with or without a text, also for a reply over the limit and for one `wanted_ids` refused:
`Applied` for a success, the `outcome` of section 14 for a refusal. When the reply cannot be read at all it is
`Unknown`, or `NotApplied` for a request that changes nothing.

## 16. Where a reply differs from the TypeScript client

| Here | There | Why |
|---|---|---|
| a commit that failed and a batch that was rolled back are `error` | `commit` throws, a batch keeps its kind | a reader of `kind` must not take a failure for a success |
| `outcome`, for every refusal | `unknownOutcome`, only where it is so | a text has no methods to ask |
| `unknown` for `wal_requires_reopen`, for a write beside a `subscribe` and for administrative operations and `tx_commit` without a proof | not told | something may have changed |
| `retryable` is `false` for the codes of a node that only reads, in an open transaction and after a commit | `true` by the code alone | the same request is refused again |
| `unknown` for operations that may be repeated (`cancel_request`), and for a write refused as `cancelled` or `result_too_large` | not told | something may have changed |
| `not_applied` for a request that only reads, whatever the code | `internal` and `timeout` count as unknown | nothing can be left |
| `not_applied` for a transaction after `timeout` and `schema_migration_in_doubt` | unknown | both come before the commit |
| no `clientAction` | what the application should do next | `code`, `message`, `outcome` and `retryable` have to do |
| `path` of a fault has names | `path` has ids, `fields` the names | a reader of the text has no dictionary |
| `details` and `message` stand in the reply | an exception has them | a text has no exceptions |
| every fault has one form, and all of it stands beside its code | some have only the code | a limit or a field would be lost |
| a refused subscription has `"subscriptionGrant": false` | `true` | it is no grant |
| `key` and `value` of `changes_since` are named | bytes, which `name_record` of the Rust client names | the ids inside mean nothing to a reader |
| `{"$unnamed": ...}` in a default | the variant of the codec | a mark no request takes |
| whole floats have `$f64` | a number | JavaScript does not tell them apart |
| a field as a value is its name | a scope and an id | as in the Rust client |
| no `variant` in the resource of `chmod` | `variant` | the form of the request |
| `interner_dump` and `interner_touch` have `incarnation` | also the raw members `0` to `3` and `typedReply` | the client keeps them for itself |
| `details` of an audit record that are no single value are `$bin` | the whole reply cannot be read | the other records are worth reading; `fromNamedReply` gives the bytes, too |

Where `repeatable.ts` and `client_action.rs` differ, the more careful one holds: an error about a time that
cannot be read (`as_of_future_version`, `resync_required` and their like) in a batch that commits operation by
operation is `unknown`, as in TypeScript; and so is `write_committed_visibility_pending` there.

## 17. A program without a server

The Rust builders write this form out of an ordinary query, and the reply becomes values again:

```rust
let names = OfflineNames::new();
let main = names.repo("main");
let mut batch = names.batch();
batch.try_query("adults", Query::from("users").with_scope(main).where_gte("age", 18))?;
let text = to_named_request(OfflineRequest::execute("app", batch)?, Confirm::No)?;
// {"op":"execute","query_version":5,"db":"app","batch":{"id":0,"queries":{"adults":{"from":"users", ...
let reply = NamedReply::parse(&answer)?;
```

`OfflineNames` stands where a client has a dictionary. The numbers it gives are valid in this program only: a
batch of it becomes this form and nothing else, a numeric batch refuses its scopes, and the numeric codec refuses
the numbers themselves. The text is made by the tables of section 10, and `parse` reads it once more before it is
given, so what the server would refuse for its form is refused here, with the same place and words.

**What is written.** A member that says what it would mean when it is left out is left out, with these exceptions:

| Member | How it is written |
|---|---|
| `repo` | always, `main` too: most operations declare only a repository that is named |
| `return_all` | `true`, unless the batch has `return_flagged()` or `return_only(..)`: a Rust batch returns every result |
| `hmac` | the word `confirm` with `Confirm::Yes`, for every operation that has the member, in nested bodies too, but not for the steps of a migration. Otherwise it is left out. A tag the builder was given is never written |
| the names of bindings | `p0`, `p1` and so on: `val::param(0)` has a number, no name |
| `alias` of a column | where the label differs from the one of section 4. A record id without a label is called `_id` |
| `id` of a batch | a number, the only form it has in Rust |

**What is refused.** The builders can say more than this form, and it types a path or an ordering by names alone.
What cannot be written, or would be read as something else, is an error with its place:

| Refused | Instead |
|---|---|
| a field from the scope of another repository, or of another `OfflineNames` | the scope of the repository of the operation |
| a field in `order_by` or `having` that is also the label of a computed or renamed column | another label; the column itself is named by its slot, `FieldTarget::Output` |
| a step of a reference that reads as a column, as `_id`, `count`, `records` or as an operation of a nested batch | another label or alias |
| an empty name, or one with `.`, `[` or `]`, in the path of a reference | a column with an ordinary label |
| `count` of a row | — |
| a literal key, a path or a document as an argument (`get_path`, `has_key`), a field name as a value | see section 8 |
| a field of a new record, at any depth, that is named `$ref`, `$query`, `$fn`, `$expr`, `$cond`, `$param` or `$event` | an update or an upsert stores it; the server refuses it in an insert |
| a body whose aliases are lost: a `BatchRequest`, a raw `SubBatchOp`, the batch of a subscription | `OfflineNames::batch`, `sub_batch` and `for_each` |
| a projection built elsewhere and added with `op` | `Batch::try_query`, which keeps the labels |

What the codec refuses in any request, such as a reference that counts rows from the end or an output column in
`where`, is refused with the words of the codec and the place `$`.

**Migrations.** The checksum of a migration is made of the names of its fields. `OfflineNames::migration_dictionaries`
has them for `SchemaMigrationSet::checksums`, with the feature `crypto` of this crate.

**Exact values.** An `f64` keeps its type: 5.0 is `{"$f64": "5"}`. A 32-bit float, such as a number of a vector,
is written with the digits it needs. Everything else is the reverse of section 3.

**The reply.** `NamedReply::parse` gives results by alias with the values of section 12, the rows of `read_log`
and `read_audit` in `records()`, any other member in `get`; or `NamedReplyError`: the refusal of the server with
its `outcome` and `retryable`, or `Unreadable` for a text that is no reply. The request has run by then, so its
outcome is `Unknown`. A word of a newer server that this version does not know, in `outcome` or in the status of a
transaction, is `Unknown`, too, and only what is `NotApplied` may be retried.
