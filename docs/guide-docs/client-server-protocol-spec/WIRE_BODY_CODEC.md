# Numeric-only Database Wire

The compact numeric MessagePack wire is the only supported database request/reply wire. Only the numeric grammar is decoded; a string-keyed request or reply body is refused. The SDK presents named APIs to consumers and maps names to numeric ids through the dictionary; consumers do not handle wire numbers. The binding source of truth for numeric ids, field positions, and wire types is [wire-dictionary.json](wire-dictionary.json); numeric value semantics are specified in [NUMERIC_WIRE_SEMANTICS.md](NUMERIC_WIRE_SEMANTICS.md).

## Scope

The numeric dictionary applies to the database protocol roots documented there. It does not imply numeric encoding for non-database data or other protocols. Health/ready text responses, Prometheus exposition, and shell output remain readable text.

## Numeric message shape

A variant or field has the number in its `id` (or `numeric_id`) where the dictionary writes one, else its position in the list; `reserved` lists numbers that are retired for good. Unit variants use their numeric variant id; payload variants and struct fields follow the numeric grammar described by the dictionary and its semantics document. Consult the dictionary rather than constructing wire messages from named Rust/SDK identifiers.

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
