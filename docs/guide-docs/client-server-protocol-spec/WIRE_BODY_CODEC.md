# Numeric-only Database Wire

The compact numeric MessagePack wire is the only supported database request/reply wire. Only the numeric grammar is decoded; a string-keyed request or reply body is refused. The SDK presents named APIs to consumers and maps names to numeric ids through the dictionary; consumers do not handle wire numbers. The binding source of truth for numeric ids, field positions, and wire types is [wire-dictionary.json](wire-dictionary.json); numeric value semantics are specified in [NUMERIC_WIRE_SEMANTICS.md](NUMERIC_WIRE_SEMANTICS.md).

## Scope

The numeric dictionary applies to the database protocol roots documented there. It does not imply numeric encoding for non-database data or other protocols. Health/ready text responses, Prometheus exposition, and shell output remain readable text.

## Numeric message shape

The dictionary has one entry per type. These rules describe the bytes of every type whose entry says nothing else:

* **Numbers.** A variant or member has the number in its `id` (or `numeric_id`) where the dictionary writes one, else its position in the list. `reserved` lists the retired numbers of a type: they are never written and are refused.
* **`struct`** is a map from the member number to the value. A member with `skip_serializing_if` is left out when it is empty; every other member is always written. A decoder misses a member with `default`, and a plain `Option` member (one without `with` or `deserialize_with`); any other missing member is an error. `Option<Option<T>>` tells a member that is absent from one that is nil.
* **`enum`** is the bare number for a `unit` variant and a one-entry map from the number to the payload for the others. The payload of a `newtype` variant is the value of its one member, that of a `struct` variant is the map of its members.
* **`newtype`** is the value of its one member.
* **Wire types.** The `type` of a member is its Rust type. Integers, `bool`, `f32` and `f64` are the MessagePack values of that name, `String` is a string, `Option<T>` is nil or `T`, `Vec<T>` and `[T; N]` are arrays, a tuple is an array of exactly its elements, `()` is nil, `TMap` and `BTreeMap` are maps, `Box<T>` is `T`. `Vec<u8>` and `[u8; N]` are therefore arrays of integers; with the fact `with: serde_bytes` they are BIN. No other `with`, `serialize_with` or `deserialize_with` changes the bytes unless a `wire_shape` says so: the name of an adapter is not a description. The member names of a type (`wire`) are for its named form in the SDKs and are never on the wire.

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
| `bare: {V: T}` | enum | The Rust variant `V` has no number: it is written as `T` alone. The MessagePack type, or the place, tells which one it is. |
| `shared: {V: [W, T]}` | enum | `V` is written under the number of `W`, with the payload `T`. |
| `split: {V: [W, ...]}` | enum | The one Rust variant `V` is written under the numbers of all these variants. |
| `never: [V, ...]` | type | These Rust variants or members are never on the wire: a codec refuses the variants and leaves out the members. |
| `only_in: {V: [place, ...]}` | enum | The variant `V` is accepted at these places only (`Type.member`, `Enum::Variant.member`, `Enum::Variant`). |

Wire types add these names to the Rust ones:

| Name | Bytes |
|---|---|
| `nil`, `never` | nil; nothing, the value cannot be written |
| `bin`, `bin16` | BIN; BIN of exactly 16 bytes |
| `bin<T>` | BIN whose content is one encoded `T` |
| `ext1<T>`, `ext2<T>` | MessagePack EXT of type 1 or 2 whose content is one encoded `T` |
| `text<T>` | string with the text of `T`: canonical base58 for a `RecordId`, decimal digits for a number |
| `field_key` | BIN with a field id in little-endian order, in the fewest of 1, 2, 4 or 8 bytes that hold it |

The dictionary is proven against the codecs in `shamir-query-types` (`wire/tests/wire_dictionary/vectors/truth`): a value for every variant and every member is made from the dictionary alone, sent through the codec and has to come back byte for byte under the same names; the shared vectors have to fit the entries; retired numbers have to be refused. A source scan compares the declarations. A changed codec changes its entry in the same commit.

Rules between members are not part of an entry:

* `SubscriptionPush`: an `Event` carries `data` and no `gap_at`; a `Gap` may carry `gap_at` and no `data`; the other kinds carry neither. The content of `data` is a `SubscriptionData` of its own; `events` of `ReplResponse::Pull` is an array of `ReplicatedEvent`.
* `SubscribeGrant` carries exactly one of `sub` and `error`; a deleted `SubscriptionRecord` carries no `value`.
* `WireFault`: `path` needs `repo`; `op_trace` stands only with a code that names an operation, `column` only with `AmbiguousOutput`, which needs both; `faults` has 1 to 32 faults without `faults` of their own.
* `TransactionInfo`: a committed transaction has `visibility` and no `reason`, an aborted one has no `visibility`, an indeterminate one has `commit_version` and neither.
* `GroupBy`: `output_slots` has one distinct slot for each of `fields`.
* `QueryResult.value` is read by the operation that was asked for, see `QueryResultValue`.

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
