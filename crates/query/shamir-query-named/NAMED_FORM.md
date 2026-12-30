# The named form of requests and replies

A named request is the JSON text of one `DbRequest`: the object the TypeScript builders make with
`.build()`, with field names instead of ids and labels instead of slots. This crate turns it into the
numeric MessagePack every client sends, which the server checks with `decode_db_request` like any other request.

```
parse(bytes)                 the form is checked, by `decode_db_request` too; nothing is resolved yet
NamedRequest::wanted()       the field names per repository, each to read or to register
NamedRequest::encode(names)  numeric MessagePack, the scope table included
```

The crate has no dictionary and no I/O. The caller resolves the names between the two steps. A request the
decoder of the server refuses never gets that far, so no name is registered for it.
Sections 1 to 10 describe requests, sections 11 to 16 the replies.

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
3. A member the dictionary gives a default may be left out. Two differ from the dictionary:
   1. `return_all` of a batch is `false` when it is left out, as in the TypeScript client, so that
      `return_result` of each operation decides (itself `true` when left out).
   2. `query_version` has to be written, and only the version the server takes is accepted: 5.

   `null` is a value only for a member that is an option. An option without a default has to be written,
   `null` included, where leaving it out would do more:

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
2. The record id is `{"identity": true}`.
3. In `order_by` and `having` a single name is first looked up among the output columns: the `alias` of a
   select item, or the label it has without one (the last part of a field, `count`, `sum_total`, the name of
   a function, `expr`). A column that shows a field under its own name is that field. Two columns of one
   label are refused. The label stays with the caller, the wire has its number. `{"type": "all"}` is the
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

1. `Read`: the whole request only reads. A name without an id becomes the reserved id no dictionary issues,
   so it matches nothing.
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
| `Name` | a field name or a repository has no id |
| `Internal` | the tables of this crate contradict themselves |

The place is `$` where only the decoder of the server knows the rule: it names members by their numbers.

## 10. Tables

`src/tables/text/wire.txt` is generated from `wire-dictionary.json` by `scripts/generate_tables.py`; a test
compares both. Where the dictionary and the codec differ, `src/tables/overrides.rs` corrects it, each
correction with its reason; a test fails for a correction the dictionary no longer needs. Requests and
replies are read by the same tables. `src/tables/text/replies.txt` has the types of the replies the
dictionary does not describe, or describes otherwise than the codec writes them; a test fails for a type
the dictionary has by now, and for a member that is missing here.

## 11. Replies

The reply to a named request is the JSON text of one `DbResponse`: the object the TypeScript client gives
its caller, with the exact values of section 3.

```
NamedRequest::reply_plan(names)     what the reply is named by; the names are those given to encode
wanted_ids(plan, bytes)             the field ids per repository that need a name
render(plan, bytes, ids, max_bytes) the named JSON
```

`bytes` is the numeric reply as the server sends it. The plan comes from the request, because the wire has
only slots: aliases of operations, labels of output columns, nested bodies, repositories, the table and the
names an operation was about. The caller reads the names between the two steps from the dictionaries whose
`incarnation` `wanted_ids` tells.

1. `kind` names the reply; its other members stand beside it:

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
   An operation whose result was not asked for is not in `results`. A text `id` of the batch comes back.
3. A row is an object. `_id` is the record id; a field or a column of that name takes its place. A whole
   record has its field names, a projection the labels of section 4. A grouping key and a column of the same
   label: the key is given.
4. `value` of a result is the object of aliases of a nested `batch`, one such object per turn of a
   `for_each`, what a function returned, or the grant of a subscription:
   `{"subscriptionGrant": true, "sourcesCount": 1, "sub": 9}`, `{"unsubscribeGrant": true, "subId": 9}`.
5. An administrative operation gives one record: its members by the table all clients share
   (`ADMIN_REPLY_MEMBERS`), or its typed reply. The replies of exports, of `changes_since`, of migrations and
   of `replication_status` keep the number that tells them, `typedReply`. `chmod`, `chown` and `chgrp`
   repeat the resource in the form of the request. The rules of a table are written as `set_table_schema`
   takes them.
6. A member without a value is left out or `null`, as in the TypeScript client: left out in results,
   pages, explanations, transactions, activity and rules, `null` in the others.
7. Members this version does not know are passed over; a variant it does not know is refused.

## 12. Values in replies

The tags are those of section 3, from the same table, and what `render` writes `parse` reads back to the
same value.

1. An integer beyond +-(2^53-1) has the tag `$i64`, above the range of `i64` the tag `$u64`. A float with a
   fraction is a plain number, a whole one is `{"$f64": "5"}`, so that it does not come back as an integer.
2. A map that would read as a tag or as an expression stands in `$map`, by the rule of section 3. It holds
   for everything whose names the user chose: rows, maps in them, aliases.
3. The wire has no decimals and no sets, so `$dec`, `$big` and `$set` are never written.
4. `changes_since` gives keys and values of records as `$bin`: the client that asks for them reads them with
   the dictionary itself.
5. A value of a function that is the name of a field is that name.
6. A document as the `default` of a schema rule is written with `$map`, but no request takes it there. A
   default that is a reference into a batch has no form and is refused.

## 13. Names of ids

1. An id is never written in the place of a name. An id without a name is refused with its repository, the
   incarnation and the id; so are names of another incarnation than the one the request declared, because
   after a replacement the same id is another field.
2. The one exception is a fault: there the refusal matters more, see section 14.
3. `create_cursor` names the rows of all pages: keep its plan with the cursor and use it for the replies to
   `fetch_next`. The plan of `fetch_next` itself names no rows.

## 14. Refusals of the server

A refusal is an ordinary reply:

```json
{
  "kind": "error",
  "code": "validation",
  "message": "Validation failed",
  "details": [{"code": "type_mismatch", "repo": "main", "path": ["age"]}],
  "fault": {
    "code": "validation",
    "faults": [{"code": "type_mismatch", "repo": "main", "path": ["age"]}]
  }
}
```

1. `code` is the word of the fault code, `message` what it means, in the words of the TypeScript client, with
   `(limit N)` when the fault has a limit. `details` are the refused fields, if there are any.
2. `fault` has all of the fault: `code`, `repo`, `path` as names, `op_trace` as aliases from the outer body
   inwards, `column` as a label, `row_index`, `iteration_index`, `grammar_member`, `numeric_limit`, `faults`.
3. What cannot be named keeps its number under another member: `path_ids`, `repo_slot`, `op_slots`,
   `column_slot`.
4. The code of a newer server is `unknown_fault(N)`, without its other members.
5. The same fault stands in the replies that carry one: `as_of_visibility_timeout`, a refused subscription, a
   failed index build, a migration in doubt. A transaction has only the code, in `reason` or `error`, and the
   refused fields in `faults`. A refusal of `repl` has its number, `fault_code`.

## 15. Limits of replies

| What | Limit |
|---|---|
| Text of the reply | `max_bytes`, checked while it is written |
| Nesting | 256 levels |

A reply that is cut off, has another type than its member, a number twice or a length it does not hold is
refused with the place. Nothing is allocated by a declared length. The kinds of `NamedError` are those of
section 9; `Name` is an id without a name.

## 16. Where a reply differs from the TypeScript client

| Here | There | Why |
|---|---|---|
| `path` of a fault has names, `path_ids` the ids without one | `path` has ids, `fields` the names | a reader of the text has no dictionary |
| `details` and `message` stand in the reply | an exception has them | a text has no exceptions |
| every fault has one form | some have only the number of the code | one form to read |
| whole floats have `$f64` | a number | JavaScript does not tell them apart |
| a field as a value is its name | a scope and an id | as in the Rust client |
| no `variant` in the resource of `chmod` | `variant` | the form of the request |
| `interner_dump` and `interner_touch` have `incarnation` | also the raw members `0` to `3` and `typedReply` | the client keeps them for itself |
| `$map` around ambiguous maps | the bare object | sent back it would run |

## 17. What has been compared

The tests compare the bytes with those of the Rust builder and with the shared vectors of the wire dictionary
(`numeric_vectors.json`), and decode every request with `decode_db_request`. The bytes the TypeScript client
sends have not been compared yet: its corpus, `named_vectors.json`, has no rows (#2833). Where this text says "as
in the TypeScript client", its source was read.
