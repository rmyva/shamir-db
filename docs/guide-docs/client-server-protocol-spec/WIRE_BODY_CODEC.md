# Numeric-only Database Wire

The compact numeric MessagePack wire is the only supported database request/reply wire. Only the numeric grammar is decoded; a string-keyed request or reply body is refused. The SDK presents named APIs to consumers and maps names to numeric ids through the dictionary; consumers do not handle wire numbers. The binding source of truth for numeric ids, field positions, and wire types is [wire-dictionary.json](wire-dictionary.json); numeric value semantics are specified in [NUMERIC_WIRE_SEMANTICS.md](NUMERIC_WIRE_SEMANTICS.md).

## Scope

The numeric dictionary applies to the database protocol roots documented there. It does not imply numeric encoding for non-database data or other protocols. Health/ready text responses, Prometheus exposition, and shell output remain readable text.

## Numeric message shape

The dictionary has one entry per type. These rules describe the bytes of every type whose entry says nothing else:

* **Numbers.** A variant or member has the number in its `id` (or `numeric_id`) where the dictionary writes one, else its position in the list. `reserved` lists the retired numbers of a type: they are never written and are refused.
* **`struct`** is a map from the member number to the value, written ascending by number. The list in the dictionary has the order of the Rust type, which may be another one (`SubscriptionSource`). A member with `skip_serializing_if` is left out when it is empty; every other member is always written. A decoder misses a member with `default`, and a plain `Option` member (one without `with` or `deserialize_with`); any other missing member is an error.
* **Default and empty.** A member that is not there has its `default_value` where the dictionary gives one: the value as it is on the wire, written as JSON, with the numbers of members as the keys of a map. Without a `default_value` it has the zero of its type: nil for an `Option`, `false`, `0`, `""`, an empty list or map. The same value is the empty one for which a member with `skip_serializing_if` is left out.
* **Nil.** An `Option<T>` that is always written is nil when it has no value. One that may be skipped is left out instead and never written as nil; a decoder reads nil there as absent or refuses it. `Option<Option<T>>` has nil as a value of its own, other than its absence.
* **`enum`** is the bare number for a `unit` variant and a one-entry map from the number to the payload for the others. The payload of a `newtype` variant is the value of its one member, that of a `struct` variant is the map of its members.
* **`newtype`** is the value of its one member.
* **Wire types.** The `type` of a member is its Rust type. Integers, `bool`, `f32` and `f64` are the MessagePack values of that name, `String` is a string, `Option<T>` is nil or `T` (see above), `Vec<T>` and `[T; N]` are arrays, a tuple is an array of exactly its elements, `()` is nil, `TMap` and `BTreeMap` are maps, `Box<T>` is `T`. `Vec<u8>` and `[u8; N]` are therefore arrays of integers; with the fact `with: serde_bytes` they are BIN. No other `with`, `serialize_with` or `deserialize_with` changes the bytes unless a `wire_shape` says so: the name of an adapter is not a description. The member names of a type (`wire`) are for its named form in the SDKs and are never on the wire.

A decoder may accept more than an encoder writes; the dictionary describes what is written.

## `wire_shape`: where the ordinary rule does not describe the bytes

An entry, or one member of it, carries a `wire_shape` with these keys and no others:

| Key | On | Meaning |
|---|---|---|
| `as: T` | type, member | The value is written as the wire type `T` instead of the declared one. |
| `one_of: [T, ...]` | type | The value is written as one of these wire types; the MessagePack type tells them apart. |
| `flatten: N` | member | The members of the type of this member stand in the same map, numbered from `N`. |
| `tagged: "payload"` | enum | A variant is the map `{0: number, 1: payload}`. |
| `tagged: "members"` | enum | A variant is the map `{0: number, ...}` with the members of its payload numbered from 1. |
| `bare: {V: T}`, `bare: {V: [T, ...]}` | enum | The Rust variant `V` has no number: it is written as `T` alone, or as one of several wire types. The MessagePack type, or the place, tells which one it is. |
| `shared: {V: [W, T]}` | enum | `V` is written under the number of `W`, with the payload `T`. |
| `split: {V: [W, ...]}` | enum | The one Rust variant `V` is written under the numbers of all these variants. |
| `never: [V, ...]` | type | These Rust variants or members are never on the wire: a codec refuses the variants and leaves out the members. |
| `only_in: {V: [place, ...]}` | enum | The codecs of the types that name this enum accept its variant `V` at these places only (`Type.member`, `Enum::Variant.member`, `Enum::Variant`; a flattened member counts for the type it stands in as well). A variant without `only_in` is accepted at every place, except as the rules below say. |

Wire types add these names to the Rust ones:

| Name | Bytes |
|---|---|
| `nil`, `never` | nil; nothing, the value cannot be written |
| `bin`, `bin16` | BIN; BIN of exactly 16 bytes |
| `bin<T>` | BIN whose content is one encoded `T` |
| `ext1<T>`, `ext2<T>` | MessagePack EXT of type 1 or 2 whose content is one encoded `T` |
| `text<T>` | string with the text of `T`: canonical base58 for a `RecordId`, decimal digits for a number |
| `field_key` | BIN with a field id in little-endian order, in the fewest of 1, 2, 4 or 8 bytes that hold it |

The dictionary is proven against the codecs in `shamir-query-types` (`wire/tests/wire_dictionary/vectors/truth`): a value for every variant and every member is made from the dictionary alone, sent through the codec and has to come back byte for byte under the same names. A member that is left out, empty or nil has to mean what its entry says, every variant has to be accepted exactly where the dictionary allows it, retired numbers have to be refused, and the shared vectors have to fit the entries. A source scan compares the declarations. A changed codec changes its entry in the same commit, and CI refuses a `wire_shape` that changed since the merge base.

## Rules an entry cannot say

A value can fit its entry and still be refused, because one part of it depends on another or takes certain values only. This is the whole list of what the codecs and validators of `shamir-query-types` refuse, with the rules of the server that belong to them. Unless a rule names the server, the codec of the type refuses the value when it reads it; most rules hold when it writes as well.

Values:

1. **Unsigned.** The numbers of members and variants, slots, field ids and the `id` of a request are unsigned MessagePack integers. A signed marker is refused, also with a value that is not negative.
2. **Once.** A member number, an operation or binding slot, a field id in a document and a repository in `BatchRequest.scopes` stand once in their map or list.
3. **Field ids.** A `FieldId` is not 0 and an `IdPath` is not empty. A `field_key` has the shortest of its widths.
4. **Large integers.** `DVal::Uint` and the `u64` of `QueryValue::Big` stand for numbers above the range of `i64` only: a smaller one is `Int`, also when it is read. A `Big` outside of `u64`, or one that would fit an `i64`, is text.
5. **Lost types.** `QueryValue` reads its `Dec` and the text of a `Big` as `Str`, and its `Set` as `List`.
6. **Text.** `text<RecordId>` is the canonical base58 form of 16 bytes. `text<NonZeroU64>` is not `"0"`.
7. **Operands.** The content of `ext1<FilterValue>` is a `QueryRef`, `FnCall`, `Expr`, `Cond`, `Param` or `Reactive`. Inside of it a `FieldRef` stands only as a direct argument of an `FnCall`. The condition of a `Cond` is free of these rules.
8. **Rows.** `QueryRecord::Full` holds a document map, and `QueryRecord::Result` any other value. A record of an `InsertOp`, `SetOp.key` and `SetOp.value` are maps too, and the key has at least one field; the server checks these.
9. **Depth.** A `DVal` nests 64 deep, one `BatchOp` in another 10, and an insert record 256, or 64 if it has operands. The server takes requests of at most 256 containers in each other and 2^21 values, and filters, filter values and select expressions of 64 levels.

Reading:

10. **Aliases.** The `alias` of a `SelectItem` is its position in `Select.items`, from 0. `SelectItem::All` stands alone.
11. **Grouping.** `GroupBy.output_slots` has one slot for each of `fields`, all different. In a `ReadQuery` a field that is itself selected (`SelectItem::Field` with the same source path) has the alias of that item or the next free slot; every other field has the next free slot. The free slots start at the number of the selected items and go up by one whenever one is taken.
12. **Output slots.** In a `ReadQuery`, `FieldTarget::Output` stands only in `GroupBy.having` and in `OrderBy`, and names the slot of a selected item or of a grouped field. It is refused in `where` and anywhere inside of `select`, the arguments of functions and the inputs of aggregates included.
13. **Functions.** Some functions take exactly one argument of a certain form, whatever the case of their name: `pick`, `omit` and `object` an `Array` of `LiteralKey`; `has_key` one `LiteralKey`; `value_nav` and `exists` one `Navigation`; `get_path` such an array or a `Navigation`.
14. **Navigation.** An index in `FilterValue::Navigation` fits an `i64`. A negative one counts from the end.
15. **Results.** `QueryResult.value` is read by the operation that was asked for, see `QueryResultValue`. The kind is not on the wire.

Batches:

16. **Scopes.** A nested batch (`SubBatchOp.batch`, `ForEachOp.batch`) has no `scopes`, not even an empty list: those of the outer request hold.
17. **Limits.** `queries`, `return_only` and `scopes` of a `BatchRequest`, `bind` of a `SubBatchOp` and `results` of a `BatchResponse` have at most 1000 entries each.
18. **Waiting.** A policy may forbid `VisibilityWait::Strict` or a `timeout_ms` above a maximum. This server has none; it refuses only a `timeout_ms` that no clock can reach.

Writing:

19. **Returned fields.** A path in `fields` of `UpdateSelect`, `DeleteSelect` and `InsertSelect` has exactly one field.
20. **Conflicts.** `InsertConflict.target` is not empty, and its paths are different and have one field each.
21. **Records.** The content of a record BIN is one complete value without bytes after it.
22. **Changes.** A deleted `SubscriptionRecord` has no `value`. `ReplicatedRecordChange` and `ChangesSinceRecordChange` have nil there for a `Delete`, which no codec checks.

Definitions:

23. **Foreign keys.** `ForeignKeyDto.ref_field` has exactly one field.
24. **Indexes.** In a `CreateIndexOp`:
    * `fts_tokenizer` is `whitespace`, `unicode`, `ngram`, `ngram` with a number from 1 to 255, or `stemmed_` with one of `english`, `en`, `russian`, `ru`, `arabic`, `ar`, `danish`, `da`, `dutch`, `nl`, `finnish`, `fi`, `french`, `fr`, `german`, `de`, `greek`, `el`, `hungarian`, `hu`, `italian`, `it`, `norwegian`, `no`, `portuguese`, `pt`, `romanian`, `ro`, `spanish`, `es`, `swedish`, `sv`, `tamil`, `ta`, `turkish`, `tr`;
    * `vector_metric` is `l2`, `dot` or `cosine`;
    * `vector_quantization` is `sq8` in any case.

    These three are checked when they are read, not when they are written.
25. **Retention.** `min_count` is not above `max_count`. The server checks it.
26. **Dictionary.** `InternerTouchOp.names` has at most 256 names, and `DictionaryTouchReceipt.ids` at most 256 ids, none of them 0. The entries of a `DictionaryDumpReceipt` ascend by id from 1, have different names of 1 to 256 bytes, and are at most 2^20.
27. **Schema migrations.** The server refuses a migration unless:
    * its `id` is not blank, its `canonical_version` is 1, and the ordinals of a plan are 1, 2, 3 and so on with a different `id` each;
    * the functions and names in `function_dependencies` are not blank and stand once each;
    * a rule has no `one_of`, `scalar`, `compare`, `foreign_key` or `unique`, its numbers are finite, and its `default` is a literal without null;
    * an index is `btree`, `fts`, `functional` or `vector`; only a `functional` one has a `functional_op`, which is `lower`, `upper`, `trim` or `length`, and none has `functional_args`;
    * a function or validator has either `source` or `wasm`, of at most 16 MiB; `lang` is `wasm` for a module and `shamir` or `rust` for a source; `optimize` is `auto`, `now` or `never`, `security` is `invoker` or `definer`, and `visibility` is `public` or `private`.

Replies:

28. **Tags.** In an enum with `tagged`, member 0 stands first in the map. The tags of `SchemaReceiptDto` and `DictionaryReceipt` are the numbers of the operations in `BatchOp`, those of `ListDirectoryReceipt` the numbers in `ListOp`. `ListIndexesReceipt.target` is always 3, the number of `ListOp::Indexes`.
29. **Transactions.** A committed `TransactionInfo` has `visibility` and no `reason`; if it is `Pending`, `blocking_version` is `visible_through` + 1. An aborted one has no `visibility`. An indeterminate one has `commit_version`, and neither `visibility` nor `reason`.
30. **Faults.** In a `WireFault`, `path` needs `repo`. `op_trace` stands only with the codes `AmbiguousOutput` and `UnknownRepoScope`. `AmbiguousOutput` needs `op_trace` and `column` and has no `path`; no other code has a `column`. `faults` has 1 to 32 faults, which have no `faults` of their own.
31. **Grants.** `subscription_grant` and `unsubscribe_grant` are always `true`. A `SubscribeGrant` has exactly one of `sub` and `error`.
32. **Pushes.** A `SubscriptionPush` of the kind `Event` has `data` and no `gap_at`; a `Gap` has no `data` and may have `gap_at`; the other kinds have neither. The content of `data` is one `SubscriptionData`. `events` of `ReplResponse::Pull` is an array of `ReplicatedEvent`.

## What may change without a new query version

* Numbers are only appended. A removed member or variant keeps its number in
  `reserved`; a numbered list that is removed entirely is recorded with all its
  numbers (live and already-reserved) in the dictionary's top-level `removed`
  register, whose rows are kept forever. CI compares the dictionary with the
  merge base: a number that disappears without `reserved` or a `removed` row,
  a row that does not match the base exactly, and any reuse or freeing of a
  registered number all fail.
* A server may add a fault code or a fault member. A client reads an unknown
  member as absent and an unknown code as `unknown_fault(N)`: not retryable,
  and a write may have been applied. The error replies this covers are
  `DbResponse::Error`; a fault nested in another reply is still read strictly.
  [future-replies.txt](future-replies.txt) holds the common vectors.
* Within one query-version major, a success reply tolerates additions: an
  unknown optional member is ignored, with everything nested inside it, and
  is neither returned to the caller nor written back in any later request.
  Everything else in a reply stays strict: a duplicate member (known or
  unknown), a missing required member, a member of the wrong type, an
  unknown variant, trailing bytes and a body past the depth cap are
  refused. A server may add an optional reply member at any time, also to
  replies to existing requests; only a NEW reply variant is sent in
  response to a new request variant or option. Requests are strict: an
  unknown request key is refused, and an optional request key is carried
  only when its feature is used; a change of the request grammar that an
  older server must name takes a new `query_version`.
* `unsupported_query_version` carries the lowest supported version in fault
  member 8 and the highest in member 9.

## Success replies within one query-version major (compatibility contract)

This is the normative compatibility contract for EVERY success reply of the
numeric protocol, in every client (Rust, TypeScript, Node), for the whole
query-version major.

A success reply is read leniently toward additions and strictly toward
corruption. Leniently: an unknown optional member is skipped — including
values nested inside a skipped member — and is neither returned to the
caller nor written back in any later request. Strictly, and refused: a
duplicate member id (known or unknown), a missing required member, a member
of the wrong type, an unknown variant, trailing bytes and a body past the
depth cap.

Requests stay strict: an unknown request member is refused, and an optional
request member travels only when its feature is used. An optional reply
member may be added at any time, also to replies to existing requests; only
a new reply variant is sent in response to a new request variant or option.
A duplicate member id remains invalid. A schema change an older peer cannot name
still takes a new `query_version`.

## Function and validator artifacts

The `source` and `wasm` members of `create_function`, `check_function` and `create_validator`, and the result of `export_function`, are opaque values: `shamir` source text, and module bytes as base64 text. The protocol does not interpret them and reads no field names from them. A request carrying `source` must also carry `lang: "shamir"`: a missing `lang` or `lang: "rust"` is refused (`rust` is no longer built by the server; the reply message points at building the module locally and uploading `wasm`). They travel alone, in a batch and inside an application schema migration, and are bounded by the 16 MiB frame and by module admission (module at most 8 MiB, source at most 1 MiB). Functions and validators created earlier from Rust source keep their stored module on the wire unchanged: `export_function` returns the same bytes as before.

A `call` result is different: it is guest output, not an artifact. A map in it crosses the wire only if every key is a registered field of the call's repo; otherwise the call is refused with `unknown_field_id`.

## Persistent files

Legacy bincode file families are rejected; the active durable formats use postcard. Readers do not fall back to bincode when postcard decoding fails. This concerns persisted files, not the MessagePack network wire.

## Protocol boundary

The database OQL/DDL exchange has one grammar, the numeric one described here.

Non-database interfaces and stored contracts keep their own representations: SCRAM authentication messages remain unchanged until the separate authentication migration; health/readiness text responses, Prometheus exposition, and shell output remain readable text; `/info` keeps its current MessagePack representation; durable and interchange artifacts (logical dumps, seed artifacts, backups) and local persistent contracts keep their existing bytes.

## Repository dictionary fence (normative)

Field ids belong to one repository dictionary, named by its 16-byte incarnation.
A request declares the incarnation of each repository it uses in its scope table
(`BatchRequest.scopes`, `CreateCursor`/`GetRecord` scopes, the `Inc` of
dictionary ops 60/61). Replies and pushes are keyed by field ids, so this holds
for reading as much as for writing.

* **Stale scope.** A declared incarnation that is not the live one is refused
  with `dictionary_mismatch`: batches, nested and `for_each` bodies, stored
  calls, every `tx_execute`, `Subscribe`, `CreateCursor`, `GetRecord`,
  dictionary dump (with `Inc`) and touch.
* **Nothing has happened** when `dictionary_mismatch` is sent: no operation of
  the request ran, nothing was written or registered and the request left no
  lock. A client may therefore discard the dictionary, fetch it again and
  resend the same request once.
* **Missing scope of field ids.** A request that sends field ids of a repository
  it does not declare (any write, a filter, projection, ordering or `$query`
  field step, a field-path DDL op) is refused with `invalid_request` before
  anything runs. Application-schema migration bodies are fenced by their
  canonical checksum instead.
* **Missing scope of a read.** A batch that reads, subscribes to, calls a stored
  function on, or asks `changes_since`, `GetTableSchema` or `DescribeTable` of a
  repository it does not declare is refused with `dictionary_mismatch` before
  anything runs, `SELECT *` and `keys` subscriptions included. It applies to an
  existing repository whose dictionary the caller may fetch (`Read` on the
  repository): any other keeps its own refusal, so the fence tells nothing
  about what exists.
* **First contact.** A client that holds no dictionary of a repository takes the
  one delivered at authorization (every login and reconnect delivers one per
  readable repository) or fetches it with dictionary dump (op 60, no `Inc`),
  which needs no scope. It does so before the read, or on the refusal.
* **One dictionary per execution.** The request stays on the repository it was
  verified against; a drop or re-create that overlaps it never redirects it to
  the replacement. A batch that drops or renames a repository it also addresses
  under a scope is refused with `invalid_request`.
* **Transactions.** A stale scope leaves a healthy transaction open. If the
  transaction's repository was replaced, the refusal also releases the handle
  and its record locks.
* **Open cursors** answer the next `FetchNext` with `dictionary_mismatch` and
  are closed. **Open subscriptions** end with one `Event` carrying
  `ReactiveError{dictionary_mismatch}` followed by `Closed`; no event of the
  replacement repository is delivered.

## Replication events

`ReplResponse::Pull.events` is one binary member holding an array of
`ReplicatedEvent` maps (the replication pull of a `replicator` or superuser
session). Two members tie an event to what it was written under; each is 16
bytes, is omitted when unknown and is ignored by a peer that does not know it:

* `ReplicatedEvent` member 7, `dictionary`: the dictionary incarnation of the
  source repository that served the reply. The `value` of every change is keyed
  by the field ids of that dictionary; name it by no other one (the same
  incarnation a dictionary dump reports).
* `ReplicatedRecordChange` member 4, `incarnation`: which table of the name in
  `table` was written. A table dropped and created again, or renamed, has another
  one. A follower must not apply one table's changes on top of another's.

A source built before these members sends neither, and a receiver then works by
name, as before.
